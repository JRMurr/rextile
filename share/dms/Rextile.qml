// The rextile daemon, for any Quickshell shell: its state, what can be done, and doing it.
// Nothing here is drawn, or tied to one shell. See docs/ipc.md.
import QtQuick
import Quickshell
import Quickshell.Io

Scope {
    id: root

    // Whether to follow the state.
    property bool watching: true
    // Whether to keep the actions current, such as while a menu shows them. Asking for them asks
    // every pane for its ports, which takes a while.
    property bool acting: false

    // The package puts its own rextile here.
    readonly property string bin: "rextile"
    readonly property int restartDelay: 2000

    // `ls --json`'s; null while the daemon is away.
    property var listing: null
    // `actions --json`'s, and the text it came as.
    property var actions: []
    property string fetched: ""
    // Whether newer actions are on their way.
    property bool stale: false
    property string actedOn: ""

    onActingChanged: {
        if (acting)
            refresh();
    }

    // Asked while an answer is on its way, asks again after it: that one may be out of date.
    function refresh() {
        stale = true;
        actionsQuery.again = actionsQuery.running;
        actionsQuery.running = true;
    }

    // The action with `id` on `target`; undefined before the actions arrive.
    function find(id, target) {
        return root.actions.find(a => a.id === id && a.target === target);
    }

    // Whether an action is on a row of the overview. A server's header takes new sessions.
    function isOn(action, row) {
        if (row.kind === "host")
            return action.id === "new-session" && action.host === row.host;
        return action.target === row.target;
    }

    // The arguments an action runs with, given what was typed; null when it shouldn't run with that.
    function argv(action, typed) {
        const { kind, initial, optional } = action.input;
        const text = typed.trim();
        if (kind === "none" || (text === "" && optional))
            return action.command;
        if (text === "" || text === initial?.trim())
            return null;
        return [...action.command, ...(kind === "words" ? text.split(/\s+/) : [text])];
    }

    function run(action, typed = "") {
        const args = action ? root.argv(action, typed) : null;
        if (args)
            root.exec(args);
    }

    function exec(args) {
        Quickshell.execDetached([root.bin, ...args]);
    }

    // What of a listing the actions depend on. Not what programs report, which changes all the time.
    function actsOn(listing) {
        const tabs = s => s.windows.map(w => [w.window_id, w.label, w.blocks.map(b => b.block_id), w.minimized.map(m => m.layer_id)]);
        const sessions = listing.sessions.map(s => [s.session_id, s.label, s.host, tabs(s)]);
        return JSON.stringify([sessions, listing.hosts, listing.forwards, listing.overview?.focused]);
    }

    function take(listing) {
        root.listing = listing;
        const actedOn = root.actsOn(listing);
        const changed = actedOn !== root.actedOn;
        root.actedOn = actedOn;
        if (changed && root.acting)
            root.refresh();
    }

    function load(text) {
        root.stale = actionsQuery.again;
        if (text === root.fetched)
            return;
        root.fetched = text;
        root.actions = JSON.parse(text || "[]");
    }

    // The daemon's state, a line at each change. It ends with the daemon.
    Process {
        id: watch

        command: [root.bin, "watch"]
        running: root.watching
        stdout: SplitParser {
            onRead: line => root.take(JSON.parse(line))
        }
        onRunningChanged: {
            if (running)
                return;
            root.listing = null;
            restart.start();
        }
    }

    Timer {
        id: restart

        interval: root.restartDelay
        onTriggered: watch.running = root.watching
    }

    Process {
        id: actionsQuery

        property bool again: false

        command: [root.bin, "actions", "--json"]
        stdout: StdioCollector {
            onStreamFinished: root.load(text)
        }
        onRunningChanged: {
            if (!running && again)
                root.refresh();
        }
    }
}
