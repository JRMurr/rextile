type Listing = {
  version: number;
  /** Whether the configured server is reachable. */
  connected: boolean;
  hosts: Array<HostEntry>;
  /** Every session's tabs and blocks. Its fields can change between releases. */
  sessions: unknown[];
  forwards: Array<ForwardEntry>;
  overview: Overview;
};

type HostEntry = { label: string, connected: boolean };

/** A forward the daemon keeps. */
type ForwardEntry = {
  /** The port on this machine. */
  local: number;
  /** The host it leads to, by label. */
  host: string;
  port: number;
};

/** The state at a glance. */
type Overview = {
  /** The shown tab; of several, the last one shown. */
  current: Current | null;
  /**
   * The session a list offers changes to, by ID: the current tab's, else the last shown
   * tab's, else the first.
   */
  focused: string | null;
  counts: Counts;
  rows: Array<Row>;
};

type Current = {
  session: string;
  /** `null` for an unnamed tab without a title. */
  tab: string | null;
  target: string;
};

/** Tabs at each level, on reachable servers. */
type Counts = {
  needs_user: number;
  error: number;
  working: number;
  done: number;
  /** Minimized panes, rather than tabs. */
  minimized: number;
};

type Row = {
  kind: RowKind;
  name: string;
  host: string | null;
  /** What `rextile show` takes; `null` for a header. */
  target: string | null;
  shown: boolean;
  /** Its server is unreachable. */
  away: boolean;
  notice: Notice | null;
  /** The tab's most urgent program, as it names itself, such as `claude-code`. */
  app: string | null;
  /** What that program says it is doing or asking, on one line. */
  message: string | null;
};

type RowKind = "host" | "session" | "tab" | "minimized";

type Notice = { level: Level, text: string };

/** How much a notice matters: what to colour it by. */
type Level = "needs_user" | "error" | "working" | "done" | "quiet";
