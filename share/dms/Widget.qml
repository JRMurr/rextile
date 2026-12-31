// A DankMaterialShell bar widget: the shown Rex tab and how many others want something. Its
// popout lists every session. `rextile watch` decides what to show; this only draws it.
import QtQuick
import Quickshell
import Quickshell.Wayland
import qs.Common
import qs.DCommon.Widgets
import qs.Modules.Plugins
import qs.Services

PluginComponent {
    id: root

    readonly property int maxLabelWidth: 280
    // The popout's share of the screen's height before it scrolls.
    readonly property real maxListShare: 0.7
    readonly property real offlineOpacity: 0.5

    // DMS's window for the list, once it has opened.
    property var popout: null

    // The action being typed for, on a row, and the text so far. The rows can move meanwhile.
    property var editing: null
    property string draft: ""

    readonly property var overview: rextile.listing?.overview ?? null
    // Typing a new host's label and addresses.
    property bool addingHost: false
    readonly property bool online: overview !== null
    readonly property var counts: overview?.counts ?? ({})
    readonly property string label: {
        const current = overview?.current;
        if (!current)
            return "";
        return current.tab ? `${current.session} › ${current.tab}` : current.session;
    }
    // Levels worth a count, most urgent first.
    readonly property var badges: [
        {
            level: "needs_user",
            mark: "!"
        },
        {
            level: "error",
            mark: "×"
        },
        {
            level: "working",
            mark: "●"
        },
        {
            level: "done",
            mark: "✓"
        },
        {
            level: "minimized",
            mark: "▁"
        }
    ].filter(badge => counts[badge.level] > 0)

    function levelColor(level) {
        switch (level) {
        case "needs_user":
            return Theme.warning;
        case "error":
            return Theme.error;
        case "working":
            return Theme.info;
        case "done":
            return Theme.success;
        default:
            return Theme.surfaceVariantText;
        }
    }

    function pick(action) {
        if (action.input.kind !== "none")
            return root.edit(action);
        rextile.run(action);
        // It would cover the tab.
        if (action.shows)
            root.closePopout();
    }

    function show(target) {
        rextile.exec(["show", target]);
        root.closePopout();
    }

    function edit(action) {
        root.draft = action.input.initial ?? "";
        root.editing = action;
    }

    function finishEdit() {
        const action = root.editing;
        rextile.run(action, root.draft);
        root.editing = null;
        // It would cover the tab.
        if (action.shows)
            root.closePopout();
    }

    // Only typing takes the keyboard. With it, closing would refocus the window from before,
    // which hides the tab just shown: it is on a special workspace.
    // Exclusively: by DMS's own choice on Hyprland, the closing menu can have what is typed go to
    // the terminal behind.
    function updateFocus() {
        if (!root.popout)
            return;
        const typing = root.editing !== null || root.addingHost;
        root.popout.customKeyboardFocus = typing ? WlrKeyboardFocus.Exclusive : WlrKeyboardFocus.None;
        root.popout.hoverDismissSuspended = typing;
    }

    onPopoutChanged: updateFocus()
    onEditingChanged: updateFocus()
    onAddingHostChanged: updateFocus()

    Connections {
        target: root.popout

        function onShouldBeVisibleChanged() {
            if (root.popout.shouldBeVisible)
                return;
            root.editing = null;
            root.addingHost = false;
        }
    }

    // A point of an item in a layer, on its screen. Qt takes a layer to be at its screen's corner.
    function onScreen(item, x, y) {
        const layer = item.QsWindow.window;
        const { anchors, margins, screen } = layer;
        const left = anchors.left ? margins.left : anchors.right ? screen.width - margins.right - layer.width : 0;
        const top = anchors.top ? margins.top : anchors.bottom ? screen.height - margins.bottom - layer.height : 0;
        const point = item.mapToItem(null, x, y);
        return { screen, x: left + point.x, y: top + point.y };
    }

    // A click on a popout that hovering opened keeps it, instead of closing it.
    pillClickAction: popout?.shouldBeVisible && popout.hoverDismissEnabled ? () => popout.hoverDismissEnabled = false : null

    // Instead of DMS's, which takes a hover for a click while there is a click action. The hover
    // can come again for the popout it opened.
    function triggerHoverPopout() {
        if (popout?.shouldBeVisible || !positionPopout())
            return;
        const pill = children.find(child => child.popoutTarget);
        PopoutManager.requestHoverPopout(pill.popoutTarget, undefined, popoutTriggerId);
    }

    layerNamespacePlugin: "rextile"
    popoutWidth: 460

    Rextile {
        id: rextile

        acting: root.popout?.shouldBeVisible ?? false
    }

    component Badges: Repeater {
        model: root.badges

        StyledText {
            required property var modelData

            text: root.counts[modelData.level] + modelData.mark
            color: root.levelColor(modelData.level)
            font.pixelSize: root.textSize
        }
    }

    component PillIcon: DIcon {
        name: "terminal"
        size: root.iconSize
        color: root.counts.needs_user > 0 ? Theme.warning : Theme.widgetIconColor
    }

    horizontalBarPill: Component {
        Row {
            spacing: Theme.spacingS
            opacity: root.online ? 1 : root.offlineOpacity

            PillIcon {
                anchors.verticalCenter: parent.verticalCenter
            }

            StyledText {
                anchors.verticalCenter: parent.verticalCenter
                visible: text !== ""
                width: Math.min(implicitWidth, root.maxLabelWidth)
                text: root.label
                textFormat: Text.PlainText
                elide: Text.ElideRight
                color: root.counts.needs_user > 0 ? Theme.warning : Theme.widgetTextColor
                font.pixelSize: root.textSize
            }

            Row {
                anchors.verticalCenter: parent.verticalCenter
                visible: root.badges.length > 0
                spacing: Theme.spacingXS

                Badges {}
            }
        }
    }

    verticalBarPill: Component {
        Column {
            spacing: Theme.spacingXS
            opacity: root.online ? 1 : root.offlineOpacity

            PillIcon {}

            Badges {}
        }
    }

    popoutContent: Component {
        PopoutComponent {
            onParentPopoutChanged: root.popout = parentPopout

            RowMenu {
                id: menu

                transientSurfaceTracker: root.popout?.transientSurfaceTracker ?? null
                actions: rextile.actions.filter(a => rextile.isOn(a, entry))
                onPicked: action => root.pick(action)
            }

            Flickable {
                width: parent.width
                height: Math.min(list.height, (root.parentScreen?.height ?? Infinity) * root.maxListShare)
                contentHeight: list.height
                clip: true
                boundsBehavior: Flickable.StopAtBounds

                Column {
                    id: list

                    width: parent.width

                    StyledText {
                        visible: !root.online
                        text: "rextile daemon offline"
                        color: Theme.surfaceVariantText
                        font.pixelSize: Theme.fontSizeMedium
                    }

                    // By index, so that rows outlive the frequent updates and keep their hover.
                    Repeater {
                        model: root.overview?.rows.length ?? 0

                        SessionRow {
                            id: row

                            required property int index

                            width: list.width
                            entry: root.overview?.rows[index] ?? ({})
                            levelColor: root.levelColor
                            icons: root.pluginData.icons ?? ""
                            draft: root.editing && rextile.isOn(root.editing, entry) ? root.draft : null
                            onPicked: root.show(entry.target)
                            onMenuRequested: (x, y) => {
                                const at = root.onScreen(row, x, y);
                                menu.openFor(entry, at.screen, at.x, at.y);
                            }
                            onEdited: text => root.draft = text
                            onRenamed: root.finishEdit()
                            onRenameCancelled: root.editing = null
                        }
                    }
                }
            }

            Footer {
                id: footer

                width: parent.width
                visible: root.online
                forwards: rextile.listing?.forwards ?? []
                hosts: rextile.listing?.hosts ?? []
                onAddingChanged: root.addingHost = adding
                onStopRequested: local => rextile.run(rextile.find("stop-forward", String(local)))
                onBrowseRequested: local => Quickshell.execDetached(["xdg-open", `http://localhost:${local}/`])
                onHostAdded: (label, endpoints) => rextile.exec(["add-host", "--", label, ...endpoints])
                onHostRemoved: label => rextile.run(rextile.find("remove-host", label))

                // Each time collapsed, so that the list comes first.
                Connections {
                    target: root.popout

                    function onShouldBeVisibleChanged() {
                        footer.expanded = false;
                    }
                }
            }
        }
    }
}
