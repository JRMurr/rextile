// What holds of rextile-term's windows whatever the user does. driver.py does the actions, and
// tells the state.
import { always, eventually } from "@antithesishq/bombadil";
import { type ActionTemplate, actions, extract, integer, weighted } from "@antithesishq/bombadil/external";

type Pane = {
  pane: number;
  kind: "tiled" | "floating";
  minimized: boolean;
  windows: number;
  columns: number;
  rows: number;
  cell: [number | null, number | null];
  window: [number, number] | null;
  // The marks it has shown.
  marks: number[];
  // What runs until Ctrl+C, if not the shell.
  program: "cat" | "mouse" | "full" | "busy" | "moving" | "blink" | null;
  // What takes the keyboard instead of the program.
  mode: "copy" | "search" | "confirm" | null;
  has_link: boolean;
  selected: boolean;
};

type State = {
  panes: Pane[];
  strays: string[];
  focused: number | null;
  frozen: boolean;
  // Since the last Reopen.
  was_frozen: boolean;
  scale: number;
  // Where each mark was typed or pasted; null if that isn't sure, and -1 for one that was declined.
  typed: { mark: number; pane: number | null; may_be_lost: boolean }[];
  crashes: string[];
  // The class of each window that opened for a pane that had one.
  doubles: string[];
  // Each text copied, and lines of it that the pane didn't have.
  copied: { pane: number; size: number; missing: string[] }[];
  // Whether each pane looked the same in a new window.
  redrawn: { pane: number; same: boolean }[];
  clicked_links: number;
  opened: string[];
};

const MOST_PANES = 4;
// Longer than a freeze, and the wait of a window for the process that is frozen.
const PATIENCE_SECS = 30;
const LINK = "https://rex.example/docs";

const state = extract((s: State) => s);
const focused = () => state.current.panes.find((p) => p.pane === state.current.focused);

export const neverCrashes = always(() => state.current.crashes.length === 0);

export const noWindowOpensTwice = always(() => state.current.doubles.length === 0);

export const everyPaneHasOneWindow = always(
  eventually(
    () => state.current.strays.length === 0 && state.current.panes.every((p) => p.windows === 1),
  ).within(PATIENCE_SECS, "seconds"),
);

const typedIn = (mark: number) => state.current.typed.find((t) => t.mark === mark)?.pane ?? null;

export const typingReachesNoOtherPane = always(() =>
  state.current.panes.every((p) =>
    p.marks.every((mark) => typedIn(mark) === null || typedIn(mark) === p.pane),
  ),
);

export const typingArrives = always(
  eventually(() =>
    state.current.typed.every(({ mark, pane, may_be_lost }) => {
      if (may_be_lost) return true;
      const there = state.current.panes.find((p) => p.pane === pane);
      return there === undefined || there.marks.includes(mark);
    }),
  ).within(PATIENCE_SECS, "seconds"),
);

// Rex is told a cell's size in whole pixels: it may be half a pixel off.
const fits = (cells: number, pixels: number, cell: number) =>
  cells >= Math.floor(pixels / (cell + 0.5)) && cells <= Math.ceil(pixels / (cell - 0.5));

export const panesFillTheirWindows = always(
  eventually(() =>
    state.current.panes.every(({ minimized, columns, rows, cell: [width, height], window }) => {
      if (minimized || window === null || width === null || height === null) return true;
      const [across, down] = window.map((size) => size * state.current.scale);
      return fits(columns, across, width) && fits(rows, down, height);
    }),
  ).within(PATIENCE_SECS, "seconds"),
);

export const copiedTextIsThePanes = always(() =>
  state.current.copied.every(({ missing }) => missing.length === 0),
);

export const newWindowsLookTheSame = always(() => state.current.redrawn.every(({ same }) => same));

export const onlyClickedLinksOpen = always(
  () =>
    state.current.opened.length <= state.current.clicked_links &&
    state.current.opened.every((url) => url === LINK),
);

export const clickedLinksOpen = always(
  eventually(() => state.current.opened.length >= state.current.clicked_links).within(
    PATIENCE_SECS,
    "seconds",
  ),
);

const each = (make: (pane: number) => ActionTemplate[]) =>
  actions(() => state.current.panes.filter((p) => !p.minimized).flatMap((p) => make(p.pane)));

const percent = integer([0, 100]);
const mode = () => focused()?.mode ?? null;
const program = () => focused()?.program ?? null;
const isPlain = () => focused() !== undefined && mode() === null;
const isThawed = () => !state.current.frozen;
const hasRoom = () => state.current.panes.length < MOST_PANES;

const layout = weighted([
  [6, each((pane) => [{ Focus: { pane } }])],
  [
    4,
    actions(() => (focused() && hasRoom() ? ["right", "down"].map((side) => ({ Split: { side } })) : [])),
  ],
  [3, actions(() => (focused() && state.current.panes.length > 1 ? ["Close"] : []))],
  [2, actions(() => (hasRoom() ? ["Undo"] : []))],
  [3, actions(() => (focused() ? ["l", "r"].map((to) => ({ Border: { to } })) : []))],
  [1, actions(() => (focused() ? ["Float"] : []))],
  [1, actions(() => (focused() ? ["Zoom"] : []))],
  [2, actions(() => (focused()?.kind === "floating" ? ["Minimize"] : []))],
  [3, actions(() => (state.current.panes.some((p) => p.minimized) ? ["Restore"] : []))],
  [1, actions(() => ["Toggle"])],
  // Out of sight.
  [20, actions(() => (focused() ? [] : ["Toggle"]))],
]);

const programs = weighted([
  [
    3,
    actions(() =>
      state.current.panes
        .filter((p) => p.program === null)
        .flatMap(({ pane }) =>
          ["clear", "lines", "long", "wide", "styles", "blocks", "links", "bell", "title", "edits", "picture", "png", "clipboard", "held", ...(isThawed() ? ["opens"] : [])].map(
            (program) => ({ Run: { program, pane } }),
          ),
        ),
    ),
  ],
  [
    1,
    actions(() =>
      state.current.panes
        .filter((p) => p.program === null)
        .flatMap(({ pane }) =>
          ["cat", "mouse", "full", "busy", "moving", "blink"].map((program) => ({ Run: { program, pane } })),
        ),
    ),
  ],
]);

const mouse = weighted([
  [
    2,
    each((pane) =>
      ["left", "right"].map((button) => ({
        Click: { pane, x: percent, y: percent, button, times: integer([1, 3]) },
      })),
    ),
  ],
  [
    3,
    each((pane) => [
      { Drag: { pane, x: percent, y: percent, to_x: percent, to_y: integer([0, 130]) } },
    ]),
  ],
  [
    2,
    each((pane) =>
      [true, false].map((up) => ({ Wheel: { pane, x: percent, y: percent, lines: integer([1, 12]), up } })),
    ),
  ],
]);

// In ghostty-config, and in keys.lua. Rex has nothing for q.
const BOUND = ["ctrl+shift+e", "ctrl+shift+u", "ctrl+shift+x", "ctrl+shift+i", "ctrl+shift+b"];
const LEAD = ["n", "ctrl+b u", "ctrl+k", "z", "f", "/", "q", "escape"];
const LEAD_SPLIT = ["s h", "s k"];

const plain = weighted([
  // Another program would not show it, or not as it is.
  [5, actions(() => (program() === null || program() === "cat" ? ["Type"] : []))],
  [
    3,
    actions(() =>
      isThawed() && (program() === null || program() === "cat")
        ? ["ctrl+shift+v", "shift+insert", "middle"].map((by) => ({ Paste: { lines: integer([1, 3]), by } }))
        : [],
    ),
  ],
  // The window asks first.
  [4, actions(() => (isThawed() && program() === "cat" ? [{ Paste: { lines: integer([2, 9]), by: "ctrl+shift+v" } }] : []))],
  [1, actions(() => (program() === null ? ["Hold"] : []))],
  [5, actions(() => (program() === null ? [] : ["Quit"]))],
  [3, actions(() => ["up", "down", "top", "bottom"].map((to) => ({ Scroll: { to } })))],
  [2, actions(() => ["bigger", "smaller", "usual"].map((to) => ({ Font: { to } })))],
  [2, actions(() => ["Search"])],
  [1, actions(() => BOUND.map((key) => ({ Bound: { key } })))],
  [
    2,
    actions(() =>
      isThawed() && program() === null ? ["files", "picture"].map((what) => ({ PasteOther: { what } })) : [],
    ),
  ],
  [
    2,
    actions(() =>
      isThawed() ? [...LEAD, ...(hasRoom() ? LEAD_SPLIT : [])].map((keys) => ({ Lead: { keys } })) : [],
    ),
  ],
  // It could start later, once thawed.
  [3, actions(() => (isThawed() ? ["Copy"] : []))],
  // Without a selection, there is little to copy.
  [1, actions(() => (isThawed() ? ["CopyOut"] : []))],
  [15, actions(() => (isThawed() && focused()?.selected ? ["CopyOut"] : []))],
  [
    12,
    actions(() =>
      isThawed() && focused()?.has_link ? [{ Link: { held: true } }, { Link: { held: false } }] : [],
    ),
  ],
]);

// Of the driver's MOVES.
const move = integer([0, 999]);

const copying = weighted([
  // A selection, and what may be wide in it.
  [3, actions(() => (isThawed() ? ["y", "D"].map((key) => ({ YankLines: { key } })) : []))],
  [8, { Move: { moves: [move, move, move, move] } }],
  [3, actions(() => (isThawed() ? ["y", "D"].map((key) => ({ Yank: { key } })) : []))],
  [1, actions(() => ["Escape"])],
]);

const searching = weighted([
  [3, actions(() => ["line", "mark", "e", " ", "zzz"].flatMap((text) => [false, true].map((pasted) => ({ Find: { text, pasted } }))))],
  [3, actions(() => ["older", "newer", "up", "down"].map((to) => ({ Step: { to } })))],
  [2, actions(() => ["Escape"])],
]);

const confirming = actions(() => ["Confirm", "Escape"]);

const keyboard = weighted([
  [1, plain.when(isPlain)],
  [1, copying.when(() => mode() === "copy")],
  [1, searching.when(() => mode() === "search")],
  [1, confirming.when(() => mode() === "confirm")],
]);

const trouble = weighted([
  [5, { Freeze: { secs: integer([1, 15]) } }],
  [2, { Stall: { secs: integer([1, 6]) } }],
  [6, "Reopen"],
  // What came meanwhile must be there.
  [15, actions(() => (state.current.was_frozen ? ["Reopen"] : []))],
  [1, "Kill"],
  [1, "Restart"],
  [2, actions(() => [1, 1.25, 1.6, 2].map((to) => ({ Scale: { to } })))],
  [1, "Wait"],
  [1, actions(() => (isThawed() && state.current.panes.length > 0 ? ["MoveTo"] : []))],
]);

const usual = weighted([
  [3, layout],
  [6, keyboard],
  [3, programs],
  [3, mouse],
  [2, trouble],
]);

// A freeze matters only if something happens during it.
const frozen = weighted([
  [3, layout],
  // Output that the window gets late, perhaps over a new connection.
  [2, programs],
  [1, keyboard],
  [1, mouse],
]);

export const user = weighted([
  [1, usual.when(isThawed)],
  [1, frozen.when(() => state.current.frozen)],
]);
