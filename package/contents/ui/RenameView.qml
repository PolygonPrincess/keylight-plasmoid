import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.plasma.components as PlasmaComponents

PlasmaComponents.ScrollView {
    id: view

    property var bridge: null
    property string targetId: ""
    property string originalName: ""
    property string currentDisplayName: ""

    readonly property string viewTitle: i18n("Rename Key Light")

    property bool busy: false
    property string errorText: ""

    signal finished()

    clip: true
    contentWidth: availableWidth
    QQC2.ScrollBar.horizontal.policy: QQC2.ScrollBar.AlwaysOff

    function _submit() {
        if (!bridge) {
            return;
        }
        var trimmed = nameField.text.trim();
        if (trimmed.length === 0) {
            return;
        }
        busy = true;
        errorText = "";
        bridge.rename(targetId, trimmed, function(resp) {
            busy = false;
            if (resp.ok) {
                view.finished();
            } else {
                errorText = resp.error || i18n("Failed to save custom label");
            }
        });
    }

    Component.onCompleted: {
        nameField.forceActiveFocus();
        nameField.selectAll();
    }

    ColumnLayout {
        width: view.availableWidth
        spacing: Kirigami.Units.smallSpacing

        ColumnLayout {
            Layout.fillWidth: true
            Layout.margins: Kirigami.Units.largeSpacing
            spacing: Kirigami.Units.smallSpacing

            PlasmaComponents.Label {
                Layout.fillWidth: true
                visible: view.originalName.length > 0
                text: i18n("Original name: %1", view.originalName)
                font.pointSize: Kirigami.Theme.smallFont.pointSize
                color: Kirigami.Theme.disabledTextColor
                elide: Text.ElideRight
            }

            PlasmaComponents.TextField {
                id: nameField
                Layout.fillWidth: true
                text: view.currentDisplayName
                enabled: !view.busy
                onAccepted: view._submit()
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

                Item { Layout.fillWidth: true }

                PlasmaComponents.Button {
                    text: i18n("Cancel")
                    enabled: !view.busy
                    onClicked: view.finished()
                }

                PlasmaComponents.Button {
                    text: i18n("Save")
                    highlighted: true
                    enabled: !view.busy && nameField.text.trim().length > 0
                    onClicked: view._submit()
                }
            }
        }
    }
}
