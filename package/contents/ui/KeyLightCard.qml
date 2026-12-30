import QtQuick
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.plasma.components as PlasmaComponents

Rectangle {
    id: card

    required property var light
    required property var bridge

    signal requestRename(var lightObj)
    signal requestChangeIp(var lightObj)

    readonly property bool isDimmed: !!(light && light.dimmed)
    readonly property bool isOnline: !!(light && light.online && !isDimmed)
    readonly property bool isOn: !!(light && light.lightOn)
    readonly property bool showSliders: isOnline || isDimmed

    property bool brightnessGrace: false
    property bool tempGrace: false

    implicitHeight: cardLayout.implicitHeight + Kirigami.Units.largeSpacing * 2
    radius: Kirigami.Units.cornerRadius
    opacity: isDimmed ? 0.55 : 1.0

    color: (isOnline && isOn)
        ? Qt.rgba(
            Kirigami.Theme.highlightColor.r,
            Kirigami.Theme.highlightColor.g,
            Kirigami.Theme.highlightColor.b,
            0.14
        )
        : Qt.rgba(
            Kirigami.Theme.alternateBackgroundColor.r,
            Kirigami.Theme.alternateBackgroundColor.g,
            Kirigami.Theme.alternateBackgroundColor.b,
            0.35
        )

    border.width: 1
    border.color: (isOnline && isOn)
        ? Qt.rgba(
            Kirigami.Theme.highlightColor.r,
            Kirigami.Theme.highlightColor.g,
            Kirigami.Theme.highlightColor.b,
            0.4
        )
        : Qt.rgba(
            Kirigami.Theme.textColor.r,
            Kirigami.Theme.textColor.g,
            Kirigami.Theme.textColor.b,
            0.12
        )

    function miredToKelvin(mired) {
        return Math.round((-4100 * mired) / 201 + 1993300 / 201);
    }

    function kelvinTint(mired) {
        var t = Math.max(0.0, Math.min(1.0, (mired - 143) / (344 - 143)));
        // Interpolate cool #88aaff -> warm #ff9944
        var r = 0x88 + t * (0xff - 0x88);
        var g = 0xaa + t * (0x99 - 0xaa);
        var b = 0xff + t * (0x44 - 0xff);
        return Qt.rgba(r / 255.0, g / 255.0, b / 255.0, 1.0);
    }

    function offlineReason(lightObj) {
        if (!lightObj) {
            return i18n("Offline");
        }
        switch (lightObj.errorKind) {
        case "light_refused":
            return i18n("Connection reset by device");
        case "not_a_light":
            return i18n("Device did not identify as a Key Light");
        case "mac_mismatch":
            return lightObj.errorMessage || i18n("Different Key Light found at this IP");
        default:
            return i18n("Unreachable");
        }
    }

    Timer {
        id: brightnessGraceTimer
        interval: 350
        repeat: false
        onTriggered: card.brightnessGrace = false
    }

    Timer {
        id: tempGraceTimer
        interval: 350
        repeat: false
        onTriggered: card.tempGrace = false
    }

    ColumnLayout {
        id: cardLayout
        anchors {
            left: parent.left
            right: parent.right
            top: parent.top
            margins: Kirigami.Units.largeSpacing
        }
        spacing: Kirigami.Units.smallSpacing

        // Top header row: power button, name + subtitle, overflow menu
        RowLayout {
            Layout.fillWidth: true
            spacing: Kirigami.Units.smallSpacing

            PlasmaComponents.ToolButton {
                icon.name: "system-shutdown"
                icon.color: (card.isOnline && card.isOn) ? Kirigami.Theme.highlightColor : Kirigami.Theme.textColor
                checkable: true
                checked: card.isOn
                enabled: card.isOnline
                onClicked: card.bridge.toggle(card.light.lightId)

                PlasmaComponents.ToolTip.visible: hovered
                PlasmaComponents.ToolTip.text: card.isOn ? i18n("Turn off") : i18n("Turn on")
            }

            ColumnLayout {
                Layout.fillWidth: true
                spacing: 0

                PlasmaComponents.Label {
                    Layout.fillWidth: true
                    text: card.light ? card.light.displayName : ""
                    font.bold: true
                    elide: Text.ElideRight
                    color: Kirigami.Theme.textColor
                }

                PlasmaComponents.Label {
                    Layout.fillWidth: true
                    text: {
                        if (!card.light) {
                            return "";
                        }
                        if (card.isDimmed) {
                            return i18n("Discovery paused · %1", card.light.ip);
                        }
                        if (card.light.isManual) {
                            return i18n("Added by IP · %1", card.light.ip);
                        }
                        return card.light.ip;
                    }
                    font.pointSize: Kirigami.Theme.smallFont.pointSize
                    elide: Text.ElideRight
                    color: Kirigami.Theme.disabledTextColor
                }
            }

            PlasmaComponents.ToolButton {
                id: menuBtn
                icon.name: "overflow-menu"
                onClicked: cardMenu.open()

                PlasmaComponents.Menu {
                    id: cardMenu
                    y: menuBtn.height

                    PlasmaComponents.MenuItem {
                        text: i18n("Rename…")
                        icon.name: "edit-rename"
                        onTriggered: card.requestRename(card.light)
                    }

                    PlasmaComponents.MenuItem {
                        visible: !!(card.light && card.light.customLabel && card.light.customLabel.length > 0)
                        height: visible ? implicitHeight : 0
                        text: i18n("Reset Name")
                        icon.name: "edit-undo"
                        onTriggered: card.bridge.resetLabel(card.light.lightId, function(resp) {
                            if (!resp.ok && resp.error) {
                                card.bridge.lastError = resp.error;
                            }
                        })
                    }

                    PlasmaComponents.MenuItem {
                        visible: !!(card.light && card.light.isManual)
                        height: visible ? implicitHeight : 0
                        text: i18n("Change IP…")
                        icon.name: "configure"
                        onTriggered: card.requestChangeIp(card.light)
                    }

                    PlasmaComponents.MenuItem {
                        visible: !!(card.light && card.light.isManual)
                        height: visible ? implicitHeight : 0
                        text: i18n("Remove Manual Light")
                        icon.name: "list-remove"
                        onTriggered: card.bridge.removeManual(card.light.lightId, function(resp) {
                            if (!resp.ok && resp.error) {
                                card.bridge.lastError = resp.error;
                            }
                        })
                    }
                }
            }
        }

        // Offline banner + "Try now"
        Kirigami.InlineMessage {
            Layout.fillWidth: true
            visible: card.light && !card.light.online && !card.isDimmed
            type: card.light && card.light.errorKind === "mac_mismatch"
                ? Kirigami.MessageType.Error
                : Kirigami.MessageType.Warning
            text: card.offlineReason(card.light)
            actions: [
                Kirigami.Action {
                    icon.name: "view-refresh"
                    text: i18n("Try now")
                    onTriggered: card.bridge.retry(card.light.lightId, function(resp) {
                        if (!resp.ok && resp.error) {
                            card.bridge.lastError = resp.error;
                        }
                    })
                }
            ]
        }

        // Brightness slider (1-100%)
        RowLayout {
            Layout.fillWidth: true
            spacing: Kirigami.Units.smallSpacing
            visible: card.showSliders
            enabled: card.isOnline

            Kirigami.Icon {
                source: "brightness-high"
                implicitWidth: Kirigami.Units.iconSizes.small
                implicitHeight: Kirigami.Units.iconSizes.small
                color: Kirigami.Theme.textColor
            }

            PlasmaComponents.Slider {
                id: brightnessSlider
                Layout.fillWidth: true
                from: 1
                to: 100
                stepSize: 1
                snapMode: PlasmaComponents.Slider.SnapAlways
                live: true

                Binding {
                    target: brightnessSlider
                    property: "value"
                    value: card.light ? card.light.brightness : 1
                    when: !brightnessSlider.pressed && !card.brightnessGrace
                }

                background: Item {
                    x: brightnessSlider.leftPadding
                    y: brightnessSlider.topPadding + brightnessSlider.availableHeight / 2 - height / 2
                    width: brightnessSlider.availableWidth
                    height: 6

                    Rectangle {
                        anchors.fill: parent
                        radius: height / 2
                        gradient: Gradient {
                            orientation: Gradient.Horizontal
                            GradientStop { position: 0.0; color: "#222222" }
                            GradientStop { position: 1.0; color: "#ffff88" }
                        }
                        border.width: 1
                        border.color: Qt.rgba(Kirigami.Theme.textColor.r, Kirigami.Theme.textColor.g, Kirigami.Theme.textColor.b, 0.25)
                    }
                }

                onMoved: {
                    card.brightnessGrace = true;
                    brightnessGraceTimer.restart();
                    card.bridge.setLight(card.light.lightId, { brightness: Math.round(value) });
                }
            }

            PlasmaComponents.Label {
                Layout.preferredWidth: Kirigami.Units.gridUnit * 3
                horizontalAlignment: Text.AlignRight
                text: Math.round(brightnessSlider.value) + "%"
                font.pointSize: Kirigami.Theme.smallFont.pointSize
                color: Kirigami.Theme.textColor
            }
        }

        // Temperature slider (143-344 mireds, Kelvin readout)
        RowLayout {
            Layout.fillWidth: true
            spacing: Kirigami.Units.smallSpacing
            visible: card.showSliders
            enabled: card.isOnline

            Kirigami.Icon {
                source: "temperature-normal"
                implicitWidth: Kirigami.Units.iconSizes.small
                implicitHeight: Kirigami.Units.iconSizes.small
                color: Kirigami.Theme.textColor
            }

            PlasmaComponents.Slider {
                id: tempSlider
                Layout.fillWidth: true
                from: 143
                to: 344
                stepSize: 1
                snapMode: PlasmaComponents.Slider.SnapAlways
                live: true

                Binding {
                    target: tempSlider
                    property: "value"
                    value: card.light ? card.light.temperature : 200
                    when: !tempSlider.pressed && !card.tempGrace
                }

                background: Item {
                    x: tempSlider.leftPadding
                    y: tempSlider.topPadding + tempSlider.availableHeight / 2 - height / 2
                    width: tempSlider.availableWidth
                    height: 6

                    Rectangle {
                        anchors.fill: parent
                        radius: height / 2
                        gradient: Gradient {
                            orientation: Gradient.Horizontal
                            GradientStop { position: 0.0; color: "#88aaff" }
                            GradientStop { position: 1.0; color: "#ff9944" }
                        }
                        border.width: 1
                        border.color: Qt.rgba(Kirigami.Theme.textColor.r, Kirigami.Theme.textColor.g, Kirigami.Theme.textColor.b, 0.25)
                    }
                }

                onMoved: {
                    card.tempGrace = true;
                    tempGraceTimer.restart();
                    card.bridge.setLight(card.light.lightId, { temperature: Math.round(value) });
                }
            }

            RowLayout {
                Layout.preferredWidth: Kirigami.Units.gridUnit * 3.4
                spacing: 4

                Rectangle {
                    width: 6
                    height: 6
                    radius: 3
                    color: card.kelvinTint(Math.round(tempSlider.value))
                }

                PlasmaComponents.Label {
                    Layout.fillWidth: true
                    horizontalAlignment: Text.AlignRight
                    text: card.miredToKelvin(Math.round(tempSlider.value)) + "K"
                    font.pointSize: Kirigami.Theme.smallFont.pointSize
                    color: Kirigami.Theme.textColor
                }
            }
        }
    }
}
