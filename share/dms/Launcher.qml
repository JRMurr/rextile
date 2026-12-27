// The DMS launcher's Rex mode: what `rextile actions` lists, to search and run. Text after the
// first ":" ending a word is the action's input; the words before it filter.
import QtQuick
import Quickshell
import qs.Services

// Not an Item: nothing here is drawn.
Scope {
    id: root

    property var pluginService: null
    // DMS reads it from plugin.json, or the plugin's settings.
    property string trigger: "rx"
    signal itemsChanged

    readonly property string pluginId: "rextile"
    readonly property string category: "Rex"
    readonly property string inputMark: ":"
    readonly property var inputMarkAt: /:(\s|$)/
    readonly property string showId: "show"
    // Above DMS's own scores, so that the order here stands.
    readonly property int topScore: 1000

    readonly property string sendId: "send"
    // Those that lists offer. Not to send the window that was focused some time ago.
    readonly property var actions: rextile.actions.filter(a => a.listed && (root.current || a.id !== root.sendId))
    // Whether the actions were asked for since the launcher opened, and whether they have come.
    property bool asked: false
    readonly property bool current: asked && !rextile.stale

    // After a first Enter, the one action to show while the filter is still `filter`: one asking
    // first, or one asking for input.
    property var armed: null

    // Typed while the launcher closes and reopens; it is the same launcher.
    property bool reopening: false

    // Later: DMS can be asking for the items right now.
    onActionsChanged: Qt.callLater(root.update)

    function update() {
        itemsChanged();
        pluginService?.requestLauncherUpdate(pluginId);
    }

    function key(action) {
        return JSON.stringify([action.id, action.detail, action.target]);
    }

    // What filters, and the input typed after the mark; null for none.
    function parse(query) {
        // A mark inside a word, as in ":5173", is no mark.
        const at = query.search(root.inputMarkAt);
        if (at < 0)
            return { filter: query.trim(), input: null };
        const input = query.slice(at + 1).trim();
        return { filter: query.slice(0, at).trim(), input: input === "" ? null : input };
    }

    function matches(action, words) {
        const text = [action.label, action.detail, action.subject].filter(t => t).join(" ").toLowerCase();
        return words.every(word => text.includes(word));
    }

    // Whether it has the input it needs.
    function ready(action, input) {
        return input !== null || action.input.kind === "none" || !!action.input.optional;
    }

    function item(action, parsed, score) {
        const { input } = parsed;
        const isShow = action.id === root.showId;
        const asking = root.armed?.key === root.key(action) && action.confirm;
        const name = action.detail ? `${action.label} ${action.detail}` : action.label;
        const parts = [action.subject];
        if (action.input.kind !== "none")
            parts.push(input !== null ? `${action.input.prompt}: ${input}` : `type “${root.inputMark} ${action.input.prompt}”`);
        const comment = parts.filter(p => p).join(" · ");
        return {
            id: root.key(action),
            // A switcher: tabs by name.
            name: asking ? action.confirm : isShow ? action.subject : name,
            comment: asking ? "Enter again to confirm" : isShow ? action.label : comment,
            icon: `material:${action.icon}`,
            action: root.key(action),
            categories: [root.category],
            _preScored: score,
            rex: action,
            parsed
        };
    }

    function getItems(query) {
        const text = query ?? "";
        const parsed = root.parse(text);
        // Once: the answer makes DMS ask for the items again.
        if (!root.asked) {
            root.asked = true;
            rextile.refresh();
        }
        if (root.armed && root.armed.filter !== parsed.filter)
            root.armed = null;

        const words = parsed.filter.toLowerCase().split(/\s+/).filter(w => w !== "");
        // With input, only what takes it.
        const taking = root.inputMarkAt.test(text);
        const shown = root.actions.filter(a => {
            if (root.armed)
                return root.key(a) === root.armed.key;
            return root.matches(a, words) && (!taking || a.input.kind !== "none");
        });
        // The switcher first.
        const ordered = [...shown.filter(a => a.id === root.showId), ...shown.filter(a => a.id !== root.showId)];
        return ordered.map((action, i) => root.item(action, parsed, root.topScore + ordered.length - i));
    }

    // DMS closes the launcher after any item; to ask, it opens again with `query`.
    function arm(action, filter, query) {
        Qt.callLater(() => {
            root.armed = { key: root.key(action), filter };
            root.reopening = true;
            const trigger = root.pluginService?.getPluginTrigger(root.pluginId) ?? root.trigger;
            PopoutService.openDankLauncherV2WithQuery(`${trigger} ${query}`);
            root.reopening = false;
        });
    }

    function executeItem(item) {
        const action = item.rex;
        const { filter, input } = item.parsed;

        if (!root.ready(action, input))
            return root.arm(action, filter, `${filter} ${root.inputMark} ${action.input.initial ?? ""}`);

        const asked = root.armed?.key === root.key(action);
        if (action.confirm && !asked)
            return root.arm(action, filter, input === null ? filter : `${filter} ${root.inputMark} ${input}`);

        root.armed = null;
        rextile.run(action, input ?? "");
    }

    // Escape, or a click elsewhere, forgets what was asked.
    Connections {
        target: PopoutService.dankLauncherV2Modal

        function onSpotlightOpenChanged() {
            if (root.reopening)
                return;
            // On opening too: DMS also asks for the items after closing.
            root.asked = false;
            if (!PopoutService.dankLauncherV2Modal.spotlightOpen)
                root.armed = null;
        }
    }

    Rextile {
        id: rextile

        watching: false
    }
}
