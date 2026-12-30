import QtQuick
import org.kde.plasma.core as PlasmaCore
import org.kde.plasma.plasmoid

PlasmoidItem {
    id: root

    KeylightBridge {
        id: keylightBridge
    }

    Plasmoid.title: i18n("Key Light Control")
    Plasmoid.status: PlasmaCore.Types.ActiveStatus
    toolTipMainText: i18n("Key Light Control")
    toolTipSubText: {
        if (!keylightBridge.daemonAvailable) {
            return i18n("Key Light daemon unavailable");
        }
        if (keylightBridge.totalCount === 0) {
            return i18n("No Key Lights found");
        }
        return i18n("Key Lights: %1 of %2 on", keylightBridge.onCount, keylightBridge.totalCount);
    }

    preferredRepresentation: Plasmoid.formFactor === PlasmaCore.Types.Planar ? fullRepresentation : null

    onExpandedChanged: isExpanded => {
        if (isExpanded) {
            keylightBridge.refresh();
        }
    }

    activationTogglesExpanded: true
    Plasmoid.icon: Qt.resolvedUrl("../images/keylight-icon.svg")

    compactRepresentation: CompactRepresentation {
        bridge: keylightBridge
        plasmoidItem: root
    }

    fullRepresentation: FullRepresentation {
        bridge: keylightBridge
    }

    Plasmoid.contextualActions: [
        PlasmaCore.Action {
            text: i18n("Toggle all lights")
            icon.name: "system-shutdown"
            enabled: keylightBridge.daemonAvailable && keylightBridge.onlineCount > 0
            onTriggered: keylightBridge.toggleAll(null)
        },
        PlasmaCore.Action {
            text: i18n("All lights on")
            icon.name: "brightness-high"
            enabled: keylightBridge.daemonAvailable && keylightBridge.onlineCount > 0
            onTriggered: keylightBridge.toggleAll(true)
        },
        PlasmaCore.Action {
            text: i18n("All lights off")
            icon.name: "brightness-low"
            enabled: keylightBridge.daemonAvailable && keylightBridge.onlineCount > 0
            onTriggered: keylightBridge.toggleAll(false)
        }
    ]
}
