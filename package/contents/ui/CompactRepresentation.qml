import QtQuick
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.plasma.plasmoid

MouseArea {
    id: compact

    required property var bridge
    required property PlasmoidItem plasmoidItem

    property bool wasExpanded: false

    Layout.minimumWidth: Kirigami.Units.iconSizes.small
    Layout.minimumHeight: Kirigami.Units.iconSizes.small
    Layout.preferredWidth: Kirigami.Units.iconSizes.medium
    Layout.preferredHeight: Kirigami.Units.iconSizes.medium

    acceptedButtons: Qt.LeftButton
    hoverEnabled: true

    onPressed: mouse => {
        wasExpanded = compact.plasmoidItem.expanded;
    }

    onClicked: mouse => {
        compact.plasmoidItem.expanded = !wasExpanded;
    }

    Kirigami.Icon {
        anchors.centerIn: parent
        width: Math.min(parent.width, parent.height)
        height: width
        source: Qt.resolvedUrl("../images/keylight-icon.svg")
        isMask: true
        color: Kirigami.Theme.textColor
        opacity: (compact.bridge && compact.bridge.onCount > 0) ? 1.0 : 0.6
    }
}