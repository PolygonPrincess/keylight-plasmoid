import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.plasma.components as PlasmaComponents

PlasmaComponents.ScrollView {
    id: view

    property var bridge: null
    property bool editMode: false
    property string targetId: ""
    property string initialIp: ""
    property int initialPort: 9123
    property string initialName: ""

    readonly property string viewTitle: editMode ? i18n("Change Light IP") : i18n("Add Key Light by IP")

    property bool busy: false
    property string errorText: ""
    property bool canForceOffline: false

    signal finished()

    clip: true
    contentWidth: availableWidth
    QQC2.ScrollBar.horizontal.policy: QQC2.ScrollBar.AlwaysOff

    function isValidIpv4(ip) {
        var parts = ip.split(".");
        if (parts.length !== 4) {
            return false;
        }
        for (var i = 0; i < 4; ++i) {
            if (!/^\d{1,3}$/.test(parts[i])) {
                return false;
            }
            var n = parseInt(parts[i], 10);
            if (isNaN(n) || n < 0 || n > 255) {
                return false;
            }
        }
        return true;
    }

    function _submit(forceOffline) {
        if (!bridge) {
            return;
        }
        var ip = ipField.text.trim();
        if (!isValidIpv4(ip)) {
            errorText = i18n("Enter a valid IPv4 address (e.g. 192.168.1.50)");
            canForceOffline = false;
            return;
        }
        var port = parseInt(portField.text.trim(), 10);
        if (isNaN(port) || port < 1 || port > 65535) {
            errorText = i18n("Port must be between 1 and 65535");
            canForceOffline = false;
            return;
        }

        busy = true;
        errorText = "";
        canForceOffline = false;

        var cb = function(resp) {
            busy = false;
            if (resp.ok) {
                view.finished();
                return;
            }
            var kind = resp.error_kind || "internal";
            if (kind === "not_a_light") {
                errorText = i18n("Not a Key Light: %1", resp.error || "");
                canForceOffline = false;
            } else if (kind === "mac_mismatch") {
                errorText = resp.error || i18n("Different Key Light found at that IP");
                canForceOffline = false;
            } else if (kind === "light_refused") {
                errorText = i18n("Connection reset by device");
                canForceOffline = true;
            } else if (kind === "unreachable") {
                errorText = i18n("Device unreachable");
                canForceOffline = true;
            } else {
                errorText = resp.error || i18n("Failed to save light");
                canForceOffline = false;
            }
        };

        if (editMode) {
            bridge.changeIp(targetId, ip, port, forceOffline, cb);
        } else {
            bridge.addManual(ip, port, nameField.text, forceOffline, cb);
        }
    }

    Component.onCompleted: {
        ipField.forceActiveFocus();
    }

    ColumnLayout {
        width: view.availableWidth
        spacing: Kirigami.Units.smallSpacing

        ColumnLayout {
            Layout.fillWidth: true
            Layout.margins: Kirigami.Units.largeSpacing
            spacing: Kirigami.Units.smallSpacing

            PlasmaComponents.Label {
                text: i18n("IPv4 Address")
                font.pointSize: Kirigami.Theme.smallFont.pointSize
            }

            PlasmaComponents.TextField {
                id: ipField
                Layout.fillWidth: true
                text: view.initialIp
                placeholderText: "192.168.1.50"
                enabled: !view.busy
                onAccepted: view._submit(false)
            }

            PlasmaComponents.Label {
                text: i18n("Port")
                font.pointSize: Kirigami.Theme.smallFont.pointSize
            }

            PlasmaComponents.TextField {
                id: portField
                Layout.fillWidth: true
                text: String(view.initialPort)
                enabled: !view.busy
                validator: IntValidator { bottom: 1; top: 65535 }
                onAccepted: view._submit(false)
            }

            PlasmaComponents.Label {
                visible: !view.editMode
                text: i18n("Name (optional)")
                font.pointSize: Kirigami.Theme.smallFont.pointSize
            }

            PlasmaComponents.TextField {
                id: nameField
                visible: !view.editMode
                Layout.fillWidth: true
                text: view.initialName
                placeholderText: i18n("Desk Key Light")
                enabled: !view.busy
                onAccepted: view._submit(false)
            }

            Kirigami.InlineMessage {
                Layout.fillWidth: true
                visible: view.errorText.length > 0
                type: Kirigami.MessageType.Error
                text: view.errorText
            }

            RowLayout {
                Layout.fillWidth: true
                Layout.topMargin: Kirigami.Units.smallSpacing

                PlasmaComponents.Button {
                    visible: view.canForceOffline
                    text: view.editMode ? i18n("Save anyway (offline)") : i18n("Add anyway (offline)")
                    enabled: !view.busy
                    onClicked: view._submit(true)
                }

                Item { Layout.fillWidth: true }

                PlasmaComponents.Button {
                    text: i18n("Cancel")
                    enabled: !view.busy
                    onClicked: view.finished()
                }

                PlasmaComponents.Button {
                    text: view.busy ? i18n("Probing…") : (view.editMode ? i18n("Save") : i18n("Add"))
                    highlighted: true
                    enabled: !view.busy && ipField.text.trim().length > 0
                    onClicked: view._submit(false)
                }
            }
        }
    }
}
