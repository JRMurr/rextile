import QtQuick
import qs.Common
import qs.DCommon.Widgets

// One of the overview's rows: a server's header, a session, a tab, or a minimized pane.
Rectangle {
    id: row

    required property var entry
    // The colour for a notice's level.
    required property var levelColor
    // A folder of `<app>.png`; empty for none.
    required property string icons
    // The name being typed, for the row or on a header for a new session; null when not typing.
    property var draft: null
    signal picked
    // A right click, at a point in the row.
    signal menuRequested(real x, real y)
    signal edited(string text)
    signal renamed
    signal renameCancelled

    readonly property bool isTab: entry.kind === "tab"
    readonly property bool isMinimized: entry.kind === "minimized"
    // How deep it sits under its session.
    readonly property int depth: isMinimized ? 2 : isTab ? 1 : 0
    readonly property bool isHost: entry.kind === "host"
    readonly property bool renaming: draft !== null
    readonly property bool working: entry.notice?.level === "working"
    // A program names itself: only a plain name becomes a path.
    readonly property bool plainApp: /^[a-z0-9-]+$/.test(entry.app ?? "")
    readonly property int rowHeight: 32
    // Also without a message, so that rows stay put as messages come and go.
    readonly property int appRowHeight: 44
    readonly property int iconSize: 20
    readonly property real awayOpacity: 0.5
    // Rex's limit.
    readonly property int maxNameLength: 128

    height: entry.app ? appRowHeight : rowHeight
    radius: Theme.cornerRadius
    color: entry.shown ? Theme.primarySelected : mouse.containsMouse ? Theme.primaryHover : "transparent"
    opacity: entry.away ? awayOpacity : 1

    Item {
        id: icon

        anchors {
            left: parent.left
            leftMargin: Theme.spacingS + row.depth * Theme.spacingL
            verticalCenter: parent.verticalCenter
        }
        visible: row.depth > 0
        width: visible ? row.iconSize : 0
        height: row.iconSize

        Image {
            id: art

            anchors.fill: parent
            source: row.icons && row.plainApp ? `file://${row.icons}/${row.entry.app}.png` : ""
            mipmap: true
        }

        DIcon {
            anchors.centerIn: parent
            visible: art.status !== Image.Ready
            name: row.entry.app ? "smart_toy" : row.isMinimized ? "minimize" : "terminal"
            size: row.iconSize
            color: Theme.surfaceVariantText
        }
    }

    StyledText {
        id: name

        anchors {
            left: icon.right
            leftMargin: row.depth > 0 ? Theme.spacingS : 0
            right: notice.left
            rightMargin: Theme.spacingS
            verticalCenter: parent.verticalCenter
            verticalCenterOffset: message.visible ? -message.height / 2 : 0
        }
        visible: !row.renaming
        text: row.entry.name ?? ""
        textFormat: Text.PlainText
        elide: Text.ElideRight
        wrapMode: Text.NoWrap
        color: row.isHost ? Theme.surfaceVariantText : Theme.surfaceText
        font.pixelSize: row.isHost ? Theme.fontSizeSmall : Theme.fontSizeMedium
        font.bold: row.depth === 0
        font.capitalization: row.isHost ? Font.AllUppercase : Font.MixedCase
    }

    StyledText {
        id: message

        anchors {
            left: name.left
            right: notice.left
            rightMargin: Theme.spacingS
            top: name.bottom
        }
        visible: text !== "" && !row.renaming
        text: row.entry.message ?? ""
        textFormat: Text.PlainText
        elide: Text.ElideRight
        wrapMode: Text.NoWrap
        color: Theme.surfaceVariantText
        font.pixelSize: Theme.fontSizeSmall
    }

    WorkingDots {
        anchors {
            right: parent.right
            rightMargin: Theme.spacingS
            verticalCenter: parent.verticalCenter
        }
        visible: row.working
        color: row.levelColor("working")
    }

    StyledText {
        id: notice

        anchors {
            right: parent.right
            rightMargin: Theme.spacingS
            verticalCenter: parent.verticalCenter
        }
        // The dots say it; the word keeps their room.
        opacity: row.working ? 0 : 1
        text: row.entry.notice?.text ?? ""
        textFormat: Text.PlainText
        color: row.levelColor(row.entry.notice?.level)
        font.pixelSize: Theme.fontSizeSmall
    }

    MouseArea {
        id: mouse

        anchors.fill: parent
        enabled: row.isHost || !!row.entry.target
        acceptedButtons: Qt.LeftButton | Qt.RightButton
        hoverEnabled: true
        cursorShape: Qt.PointingHandCursor
        onClicked: event => {
            if (event.button === Qt.LeftButton) {
                // A host's header shows nothing.
                if (!row.isHost)
                    row.picked();
                return;
            }
            // Its server couldn't be told.
            if (!row.entry.away)
                row.menuRequested(event.x, event.y);
        }
    }

    Loader {
        anchors {
            left: icon.right
            leftMargin: name.anchors.leftMargin
            right: notice.left
            rightMargin: Theme.spacingS
            verticalCenter: parent.verticalCenter
        }
        active: row.renaming

        sourceComponent: DTextField {
            height: row.rowHeight
            topPadding: 0
            bottomPadding: 0
            maximumLength: row.maxNameLength
            placeholderText: row.isHost ? "New session's name, or Enter for none" : "New name"
            hidePlaceholderOnFocus: false
            onAccepted: row.renamed()
            Keys.onEscapePressed: row.renameCancelled()

            Component.onCompleted: {
                text = row.draft;
                textEdited.connect(() => row.edited(text));
                forceActiveFocus();
                selectAll();
            }
        }
    }
}
