import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.plasma.core as PlasmaCore
import org.kde.plasma.components as PlasmaComponents
import org.kde.plasma.extras as PlasmaExtras
import org.kde.plasma.plasmoid

PlasmaExtras.Representation {
    id: fullRep

    property var bridge: null

    readonly property bool connecting: bridge ? bridge.connecting : true
    readonly property bool daemonAvailable: !!(bridge && bridge.daemonAvailable)
    readonly property bool masterOn: !!(bridge && bridge.masterOn)
    readonly property int onCount: bridge ? bridge.onCount : 0
    readonly property int totalCount: bridge ? bridge.totalCount : 0
    readonly property int onlineCount: bridge ? bridge.onlineCount : 0
    readonly property int lightsCount: bridge ? bridge.lightsCount : 0
    readonly property string lastError: bridge ? bridge.lastError : ""
    readonly property bool containmentDrawsHeading: Boolean(Plasmoid.containmentDisplayHints & PlasmaCore.Types.ContainmentDrawsPlasmoidHeading)

    implicitWidth: Kirigami.Units.gridUnit * 21
    implicitHeight: Kirigami.Units.gridUnit * 22
    Layout.minimumWidth: Kirigami.Units.gridUnit * 18
    Layout.minimumHeight: Kirigami.Units.gridUnit * 14
    Layout.preferredWidth: implicitWidth
    Layout.preferredHeight: implicitHeight
    collapseMarginsHint: true

    header: PlasmaExtras.PlasmoidHeading {
        contentItem: RowLayout {
            spacing: Kirigami.Units.smallSpacing

            PlasmaComponents.ToolButton {
                visible: stackView.depth > 1
                icon.name: "go-previous"
                onClicked: stackView.pop()

                PlasmaComponents.ToolTip.visible: hovered
                PlasmaComponents.ToolTip.text: i18n("Back")
            }

            ColumnLayout {
                Layout.fillWidth: true
                spacing: 0

                PlasmaExtras.Heading {
                    level: 4
                    visible: stackView.depth > 1 || !fullRep.containmentDrawsHeading
                    text: stackView.depth > 1 && stackView.currentItem && stackView.currentItem.viewTitle
                        ? stackView.currentItem.viewTitle
                        : i18n("Key Lights")
                    elide: Text.ElideRight
                    Layout.fillWidth: true
                }

                Item {
                    Layout.fillWidth: true
                    visible: stackView.depth === 1 && fullRep.containmentDrawsHeading && fullRep.totalCount === 0
                }

                PlasmaComponents.Label {
                    visible: stackView.depth === 1 && fullRep.totalCount > 0
                    Layout.fillWidth: fullRep.containmentDrawsHeading
                    text: i18n("%1 of %2 on", fullRep.onCount, fullRep.totalCount)
                    font.pointSize: Kirigami.Theme.smallFont.pointSize
                    color: Kirigami.Theme.disabledTextColor
                }
            }

            PlasmaComponents.ToolButton {
                visible: stackView.depth === 1 && fullRep.lightsCount > 1
                icon.name: "system-shutdown"
                checkable: true
                checked: fullRep.masterOn
                enabled: fullRep.daemonAvailable && fullRep.onlineCount > 0
                onClicked: {
                    if (fullRep.bridge) {
                        fullRep.bridge.toggleAll(null);
                    }
                }

                PlasmaComponents.ToolTip.visible: hovered
                PlasmaComponents.ToolTip.text: i18n("Toggle all lights")
            }

            PlasmaComponents.ToolButton {
                visible: stackView.depth === 1
                icon.name: "list-add"
                enabled: fullRep.daemonAvailable
                onClicked: stackView.push(addEditViewComponent, {
                    editMode: false,
                    targetId: "",
                    initialIp: "",
                    initialPort: 9123,
                    initialName: ""
                })

                PlasmaComponents.ToolTip.visible: hovered
                PlasmaComponents.ToolTip.text: i18n("Add Key Light by IP")
            }

            PlasmaComponents.ToolButton {
                visible: stackView.depth === 1 && !fullRep.containmentDrawsHeading
                icon.name: "configure"
                onClicked: {
                    var act = Plasmoid.internalAction("configure");
                    if (act) {
                        act.trigger();
                    }
                }

                PlasmaComponents.ToolTip.visible: hovered
                PlasmaComponents.ToolTip.text: i18n("Settings")
            }
        }
    }

    contentItem: QQC2.StackView {
        id: stackView
        clip: true
        initialItem: mainViewComponent

        Component {
            id: mainViewComponent

            ColumnLayout {
                spacing: 0

                Kirigami.InlineMessage {
                    id: errorBanner
                    Layout.fillWidth: true
                    Layout.margins: Kirigami.Units.smallSpacing
                    type: Kirigami.MessageType.Error
                    visible: fullRep.daemonAvailable && fullRep.lastError.length > 0
                    text: fullRep.lastError
                    showCloseButton: true
                    onVisibleChanged: {
                        if (!visible && fullRep.bridge) {
                            fullRep.bridge.lastError = "";
                        }
                    }
                }

                Loader {
                    id: stateLoader
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    sourceComponent: fullRep.connecting
                        ? connectingComponent
                        : (!fullRep.daemonAvailable
                            ? daemonUnavailableComponent
                            : (fullRep.lightsCount > 0 ? lightListComponent : emptyLightsComponent))
                }
            }
        }

        Component {
            id: connectingComponent
            Item {
                PlasmaComponents.BusyIndicator {
                    anchors.centerIn: parent
                    running: true
                }
            }
        }

        Component {
            id: daemonUnavailableComponent
            Flickable {
                id: unavailFlick
                clip: true
                boundsBehavior: Flickable.StopAtBounds
                contentWidth: width
                contentHeight: Math.max(height, unavailMsg.implicitHeight + Kirigami.Units.largeSpacing * 2)

                PlasmaExtras.PlaceholderMessage {
                    id: unavailMsg
                    width: Math.max(100, unavailFlick.width - Kirigami.Units.gridUnit * 2)
                    x: Math.round((unavailFlick.width - width) / 2)
                    y: Math.max(Kirigami.Units.largeSpacing, Math.round((unavailFlick.height - implicitHeight) / 2))
                    iconName: Qt.resolvedUrl("../images/keylight-icon.svg")
                    text: i18n("Daemon unavailable")
                    explanation: fullRep.lastError.length > 0
                        ? i18n("Start keylightd (systemctl --user start keylightd).\n%1", fullRep.lastError)
                        : i18n("Start keylightd (systemctl --user start keylightd) to control Key Lights.")
                    helpfulAction: Kirigami.Action {
                        icon.name: "view-refresh"
                        text: i18n("Retry")
                        onTriggered: {
                            if (fullRep.bridge) {
                                fullRep.bridge.refresh();
                            }
                        }
                    }
                }
            }
        }

        Component {
            id: emptyLightsComponent
            Flickable {
                id: emptyFlick
                clip: true
                boundsBehavior: Flickable.StopAtBounds
                contentWidth: width
                contentHeight: Math.max(height, emptyMsg.implicitHeight + Kirigami.Units.largeSpacing * 2)

                PlasmaExtras.PlaceholderMessage {
                    id: emptyMsg
                    width: Math.max(100, emptyFlick.width - Kirigami.Units.gridUnit * 2)
                    x: Math.round((emptyFlick.width - width) / 2)
                    y: Math.max(Kirigami.Units.largeSpacing, Math.round((emptyFlick.height - implicitHeight) / 2))
                    iconName: Qt.resolvedUrl("../images/keylight-icon.svg")
                    text: i18n("No Key Lights found")
                    explanation: i18n("Waiting for mDNS discovery, or add a Key Light manually by IP.")
                    helpfulAction: Kirigami.Action {
                        icon.name: "list-add"
                        text: i18n("Add Light by IP…")
                        onTriggered: stackView.push(addEditViewComponent, {
                            editMode: false,
                            targetId: "",
                            initialIp: "",
                            initialPort: 9123,
                            initialName: ""
                        })
                    }
                }
            }
        }

        Component {
            id: lightListComponent
            PlasmaComponents.ScrollView {
                id: lightScroll
                clip: true
                contentWidth: availableWidth
                QQC2.ScrollBar.horizontal.policy: QQC2.ScrollBar.AlwaysOff

                ListView {
                    id: lightList
                    clip: true
                    spacing: Kirigami.Units.smallSpacing
                    topMargin: Kirigami.Units.smallSpacing
                    bottomMargin: Kirigami.Units.smallSpacing
                    leftMargin: Kirigami.Units.smallSpacing
                    rightMargin: Kirigami.Units.smallSpacing
                    model: fullRep.bridge ? fullRep.bridge.lightsModel : null

                    delegate: KeyLightCard {
                        required property var model
                        width: Math.max(0, lightScroll.availableWidth - lightList.leftMargin - lightList.rightMargin)
                        light: model
                        bridge: fullRep.bridge
                        onRequestRename: function(lightObj) {
                            stackView.push(renameViewComponent, {
                                targetId: lightObj.lightId,
                                originalName: lightObj.originalName,
                                currentDisplayName: lightObj.displayName
                            });
                        }
                        onRequestChangeIp: function(lightObj) {
                            stackView.push(addEditViewComponent, {
                                editMode: true,
                                targetId: lightObj.lightId,
                                initialIp: lightObj.ip,
                                initialPort: lightObj.port,
                                initialName: lightObj.displayName
                            });
                        }
                    }
                }
            }
        }

        Component {
            id: addEditViewComponent
            AddEditIpView {
                bridge: fullRep.bridge
                onFinished: stackView.pop()
            }
        }

        Component {
            id: renameViewComponent
            RenameView {
                bridge: fullRep.bridge
                onFinished: stackView.pop()
            }
        }
    }
}
