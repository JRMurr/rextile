type Event =
  | { event: "session_created" } & Place
  | { event: "session_closed" } & Place
  | { event: "tab_created" } & Place
  | { event: "tab_closed" } & Place
  | { event: "tab_shown" } & Place
  | {
      event: "notice";
      level: Level;
      text: string;
      /** The program that reports it, as it names itself. */
      app: string | null;
      message: string | null;
      session_id: string;
      session: string;
      /** Where its programs run; `null` on the configured server. */
      host: string | null;
      tab_id: string | null;
      tab: string | null;
    }
  | { event: "host_connected", host: string | null }
  | { event: "host_disconnected", host: string | null };

/** Where it happened. */
type Place = {
  session_id: string;
  session: string;
  /** Where its programs run; `null` on the configured server. */
  host: string | null;
  tab_id: string | null;
  tab: string | null;
};
