// What holds of rextile-term's windows whatever the user does. driver.py does the actions, and
// tells the state.
import { always, eventually } from "@antithesishq/bombadil";
import { actions, extract, integer, weighted } from "@antithesishq/bombadil/external";

type Pane = {
  pane: number;
  windows: number;
  columns: number;
  rows: number;
  cell: [number | null, number | null];
  window: [number, number] | null;
  marks: number[];
  mode: "copy" | "search" | null;
};

type State = {
  panes: Pane[];
  strays: string[];
  focused: number | null;
  frozen: boolean;
  // Where each mark was typed; null if the focus moved meanwhile.
  typed: { mark: number; pane: number | null }[];
  crashes: string[];
  // The class of each window that opened for a pane that had one.
  doubles: string[];
};

const MOST_PANES = 4;
// Longer than a freeze, and the wait of a window for the process that is frozen.
const PATIENCE_SECS = 30;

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
    state.current.typed.every(({ mark, pane }) => {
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
    state.current.panes.every(({ columns, rows, cell: [width, height], window }) => {
      if (window === null || width === null || height === null) return true;
      return fits(columns, window[0], width) && fits(rows, window[1], height);
    }),
  ).within(PATIENCE_SECS, "seconds"),
);

const plain = () => focused()?.mode === null;

const typing = weighted([
  [6, actions(() => (plain() ? ["Type"] : []))],
  [4, actions(() => (focused()?.mode ? ["Escape"] : []))],
]);

const layout = weighted([
  [4, actions(() => state.current.panes.map((p) => ({ Focus: { pane: p.pane } })))],
  [
    3,
    actions(() =>
      focused() && state.current.panes.length < MOST_PANES
        ? [{ Split: { side: "right" } }, { Split: { side: "down" } }]
        : [],
    ),
  ],
  [2, actions(() => (focused() && state.current.panes.length > 1 ? ["Close"] : []))],
  [1, actions(() => (state.current.panes.length < MOST_PANES ? ["Undo"] : []))],
  [2, actions(() => (focused() ? [{ Border: { to: "l" } }, { Border: { to: "r" } }] : []))],
]);

const modes = actions(() =>
  plain()
    ? ["Copy", "Search", ...["bigger", "smaller", "usual"].map((to) => ({ Font: { to } }))]
    : [],
);

const trouble = weighted([
  [1, actions(() => (state.current.frozen ? [] : [{ Freeze: { secs: integer([1, 15]) } }]))],
  [1, { Stall: { secs: integer([1, 6]) } }],
  [1, "Wait"],
]);

const usual = weighted([
  [4, layout],
  [3, typing],
  [2, modes],
  [2, trouble],
]);

// A freeze matters only if something happens during it.
export const user = weighted([
  [2, usual.when(() => !state.current.frozen)],
  [2, layout.when(() => state.current.frozen)],
  [1, typing.when(() => state.current.frozen)],
]);
