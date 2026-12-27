import QtQuick
import qs.Widgets

// A row's right-click menu: the actions on its target. What ends programs asks first.
DContextMenu {
    id: menu

    property var entry: ({})
    // Those of `rextile actions --json` on it.
    property var actions: []
    // The action being asked about.
    property var confirming: null
    signal picked(var action)

    // A left click does it.
    readonly property string showId: "show"
    readonly property var own: actions.filter(a => a.id !== showId)
    // What ends programs last.
    readonly property var ordered: [...own.filter(a => !a.confirm), ...own.filter(a => a.confirm)]

    readonly property var items: ordered.map(action => ({
                type: "item",
                icon: action.icon,
                text: (action.detail ? `${action.label} ${action.detail}` : action.label) + (action.confirm ? "…" : ""),
                isDestructive: !!action.confirm,
                keepOpen: !!action.confirm,
                // Later: it replaces the item being clicked.
                action: () => action.confirm ? Qt.callLater(() => menu.confirming = action) : menu.picked(action)
            }))
    // Shorter than the actions, so that a double click doesn't confirm.
    readonly property var confirmation: [
        {
            type: "item",
            icon: confirming?.icon ?? "",
            text: confirming?.confirm ?? "",
            isDestructive: true,
            action: () => menu.picked(menu.confirming)
        },
        {
            type: "item",
            icon: "undo",
            text: "Cancel"
        }
    ]

    layerNamespace: "rextile:menu"
    menuItems: confirming ? confirmation : items

    function openFor(row, screen, x, y) {
        entry = row;
        confirming = null;
        open(screen, x, y, false);
    }
}
