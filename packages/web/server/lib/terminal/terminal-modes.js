// What a terminal emulator has to be told before it can continue from the middle of a program's output. The replay
// buffer feeds it the output it throws away, so the modes are those in force where the kept output starts.
const ALTERNATE_SCREEN = new Set([47, 1047, 1049]);
const CURSOR_VISIBLE = 25;
// Application cursor keys, mouse reporting (what, then how), focus reports, bracketed paste.
const SWITCHES = [1, 9, 1000, 1002, 1003, 1004, 1005, 1006, 1015, 1016, 2004];
// eslint-disable-next-line no-control-regex
const SEQUENCE = /\x1b(?:\[\?([\d;]*)([hl])|\[(!)p|([=>c]))/g;
// An escape sequence that has begun and not ended; a text one (a title) only up to a length worth carrying.
// eslint-disable-next-line no-control-regex
const UNFINISHED = /^\x1b(?:[ -/]*|\[[0-?]*[ -/]*|[\]P_^X][^\x07\x1b]{0,4096})$/;

export const createTerminalModes = () => ({ on: new Set([CURSOR_VISIBLE]), keypad: false, unfinished: '' });

const reset = (modes) => {
  modes.on = new Set([CURSOR_VISIBLE]);
  modes.keypad = false;
};

export const trackTerminalModes = (modes, data) => {
  if (!modes.unfinished && !data.includes('\x1b')) return;
  const text = modes.unfinished + data;
  for (const [, numbers, onOff, soft, single] of text.matchAll(SEQUENCE)) {
    if (single === 'c') reset(modes);
    else if (single) modes.keypad = single === '=';
    else if (soft) { modes.on.add(CURSOR_VISIBLE); modes.on.delete(1); modes.keypad = false; }
    else for (const number of numbers.split(';').map(Number)) {
      const mode = ALTERNATE_SCREEN.has(number) ? 1047 : number;
      if (onOff === 'h') modes.on.add(mode); else modes.on.delete(mode);
    }
  }
  const last = text.lastIndexOf('\x1b');
  const tail = last < 0 ? '' : text.slice(last);
  modes.unfinished = UNFINISHED.test(tail) ? tail : '';
};

/**
 * Text that puts any emulator, fresh or not, into these modes, ending with a sequence that was cut in two so that the
 * output after it completes it. 1047 changes the screen without moving the cursor, so it may be said twice.
 */
export const terminalModesPrefix = (modes) => {
  const say = (mode) => `\x1b[?${mode}${modes.on.has(mode) ? 'h' : 'l'}`;
  // Switching one kind of mouse report off may switch the others off too: first all off, then what is on.
  const off = SWITCHES.filter((mode) => !modes.on.has(mode));
  const on = SWITCHES.filter((mode) => modes.on.has(mode));
  return `${say(1047)}\x1b[m${off.map(say).join('')}${on.map(say).join('')}${say(CURSOR_VISIBLE)}\x1b${modes.keypad ? '=' : '>'}${modes.unfinished}`;
};
