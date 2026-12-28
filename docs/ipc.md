# rextile for bars, shells and scripts

Everything a front-end needs comes from the `rextile` command; no front-end needs logic of
its own. The DUX shell plugin in `share/dms/` uses only what is described here.

## State

`rextile ls --json` prints the state once. `rextile watch` prints it as one JSON line, then
another at each change.

```json
{
  "version": 1,
  "connected": true,
  "hosts": [{ "label": "attic", "connected": true }],
  "forwards": [{ "local": 5173, "host": "attic", "port": 5173 }],
  "overview": {
    "current": { "session": "work", "tab": "nvim", "target": "window:…" },
    "focused": "session:…",
    "counts": { "needs_user": 1, "error": 0, "working": 2, "done": 0, "minimized": 1 },
    "rows": [
      {
        "kind": "session",
        "name": "work",
        "host": null,
        "target": "session:…",
        "shown": false,
        "away": false,
        "notice": null,
        "app": null,
        "message": null
      }
    ]
  },
  "sessions": []
}
```

- `version` changes when a field goes away or changes meaning, but not when one is added.
- `overview` is what to draw:
  - `rows` lists every session in order, each followed by its tabs. A `kind: "host"` header row
    per server groups them, also over no sessions. Its `host` is null for the configured server.
    A tab's minimized panes follow it, as `kind: "minimized"`.
  - `notice.level` is one of `needs_user`, `error`, `working`, `done` or `quiet`.
  - `app` and `message` are what the tab's most urgent program reports.
  - `focused` is the session of the current tab, else of the last shown one, else the first.
- `target` is what `rextile show`, `hide` and `toggle` take. A minimized pane's is for `show` only,
  which brings it back.
- `sessions` holds every session's tabs and blocks in detail. Its fields can change between
  releases; prefer `overview`.

## Actions

`rextile actions --json` lists everything that can be done, and to what. For a Quickshell shell,
[`Rextile.qml`](https://github.com/JRMurr/rextile/blob/main/share/dms/Rextile.qml) does what follows.

```json
{
  "id": "close-tab",
  "label": "Close tab",
  "detail": null,
  "subject": "nvim · work",
  "target": "window:…",
  "host": null,
  "icon": "close",
  "input": { "kind": "none" },
  "confirm": "Close “nvim” and end its programs?",
  "command": ["close-tab", "window:…"],
  "shows": false,
  "listed": true
}
```

- To run an action, run `rextile` with its `command`. For `input`:
  - `none`: nothing to ask.
  - `text`: ask for a line, starting from `initial`, and pass it as one more argument. Don't run
    the action while the line is still `initial`. Without a line, run it only when `optional`.
  - `words`: ask, and pass each word as its own argument. Don't run the action without any.
- `clear-name` gives back Rex's own name, since an empty `rename` doesn't run.
- `shows` tells that the action puts a tab on screen, so a popout should close.
- When `confirm` is set, ask that question first: the action ends programs or forgets
  something.
- `target` matches a row's `target`. An action with no target acts on nothing in particular,
  such as `new-session`, whose `host` matches a header row's.
- `send` moves the focused window of another program into the tab `target`, or out of it. There is
  none while a pane has the focus. The command names the window, so list the actions again each time
  a menu opens.
- `run` is an action from Rex's config, with its own title as `label`.
- `icon` is a Material Symbols name.
- A list of every action, such as a launcher, shows only those with `listed`: what changes a
  session or its tabs, only for the `focused` session. A menu on one row shows all of its own.
- Listing actions asks every pane which ports it listens on, so the answer can take up to
  2 seconds. Fetch it when a menu opens, not on every state change.

## Events

`rextile events` prints one JSON line per change, from the moment it starts:

```json
{"event": "notice", "session_id": "session:…", "session": "work", "host": null,
 "tab_id": "window:…", "tab": "claude", "level": "needs_user", "text": "Needs you",
 "app": "claude-code", "message": "Allow Bash: cargo test?"}
```

- The events are `session_created`, `session_closed`, `tab_created`, `tab_closed`,
  `tab_shown`, `notice`, `host_connected` and `host_disconnected`. The two `host_` events
  carry only `host`, which is `null` for the configured server.
- A `notice` event comes when a tab's level changes, such as from `working` to `needs_user`.
- What a host has when the daemon first reads it isn't reported, nor is that it connected, so
  starting the daemon doesn't report every existing session as new.

For a script that should run on each event, set `hook` in `config.toml`. It runs through
`sh -c`, with the event's JSON on stdin and the event's name in `$REXTILE_EVENT`:

```toml
hook = '''
[ "$REXTILE_EVENT" = notice ] || exit 0
jq -r 'select(.level == "needs_user") | "\(.tab): \(.message // .text)"' |
  xargs -r -d '\n' notify-send rex
'''
```
