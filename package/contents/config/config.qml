import QtQuick
import org.kde.plasma.configuration

ConfigModel {
    ConfigCategory {
        name: i18n("General")
        icon: "configure"
        source: "ConfigGeneral.qml"
    }
    ConfigCategory {
        name: i18n("Discovery")
        icon: "view-refresh"
        source: "ConfigDiscovery.qml"
    }
    ConfigCategory {
        name: i18n("Performance")
        icon: "preferences-system-performance"
        source: "ConfigPerformance.qml"
    }
}
