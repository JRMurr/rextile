/** Something to do, ready to run as `rextile <command>`. */
type Action = {
  /** What it does, the same for every target: such as `rename`. */
  id: string;
  /** The words for `id`. */
  label: string;
  /** What sets it apart from others of its `id` on the same target, such as a port. */
  detail: string | null;
  /** What it acts on, in words; `null` for an action on nothing in particular. */
  subject: string | null;
  /** What it acts on, by ID, as the listing names it. */
  target: string | null;
  /** The host a new session goes on; `null` for the configured server. */
  host: string | null;
  /** A Material Symbols name. */
  icon: string;
  input: Input;
  /** The question to ask first, when it ends programs or forgets something. */
  confirm: string | null;
  /** The `rextile` arguments. Typed input goes after them. */
  command: Array<string>;
  /** Whether it puts a tab on screen, which a popout would cover. */
  shows: boolean;
  /**
   * Whether a list of every action, such as a launcher, offers it. Such a list offers what
   * changes a session or its tabs only for the focused session.
   */
  listed: boolean;
};

/** What to ask for before running it. */
type Input =
  | { kind: "none" }
  | {
      kind: "text";
      prompt: string;
      /** To start from; it doesn't run while the text is still this. */
      initial: string;
      /** Whether it runs without any text. */
      optional: boolean;
    }
  | { kind: "words", prompt: string };
