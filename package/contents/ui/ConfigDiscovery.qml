import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kcmutils as KCM
import org.kde.kirigami as Kirigami
import org.kde.plasma.plasma5support as Plasma5Support

KCM.SimpleKCM {
    id: page

    signal configurationChanged
    property bool unsavedChanges: false

    property int _reqCounter: 0
    property bool _loading: true
    property string _errorText: ""

    function _runCtl(args) {
        _reqCounter += 1;
        var quoted = [];
        for (var i = 0; i < args.length; ++i) {
            quoted.push("'" + String(args[i]).replace(/'/g, "'\\''") + "'");
        }
        ctlSource.connectSource("PATH=\"$HOME/.local/bin:$PATH\" _REQ=" + _reqCounter + " keylight-ctl " + quoted.join(" "));
    }

    function saveConfig() {
        var mode = dimRadio.checked ? "dim" : "hide";
        _runCtl([
            "settings-set",
            "--discovery-enabled", discoveryCheck.checked ? "true" : "false",
            "--discovered-when-disabled", mode
        ]);
    }

    Plasma5Support.DataSource {
        id: ctlSource
        engine: "executable"
        onNewData: function(sourceName, data) {
            ctlSource.disconnectSource(sourceName);
            var raw = (data["stdout"] || "").trim();
            var errRaw = (data["stderr"] || "").trim();
            if (!raw) {
                page._errorText = errRaw || i18n("keylightd daemon unavailable");
                page._loading = false;
                return;
            }
            try {
                var resp = JSON.parse(raw);
                if (resp.ok && resp.settings) {
                    page._loading = true;
                    page._errorText = "";
                    discoveryCheck.checked = !!resp.settings.discovery_enabled;
                    hideRadio.checked = resp.settings.discovered_when_disabled !== "dim";
                    dimRadio.checked = resp.settings.discovered_when_disabled === "dim";
                    page.unsavedChanges = false;
                    page._loading = false;
                } else if (!resp.ok) {
                    page._errorText = resp.error || i18n("Failed to update discovery settings");
                }
            } catch (e) {
                page._errorText = errRaw || raw;
            }
        }
    }

    Component.onCompleted: _runCtl(["settings-get"])

    QQC2.ButtonGroup {
        id: disabledBehaviorGroup
        buttons: [hideRadio, dimRadio]
    }

    Kirigami.FormLayout {
        Kirigami.InlineMessage {
            Layout.fillWidth: true
            visible: page._errorText.length > 0
            type: Kirigami.MessageType.Error
            text: page._errorText
        }

        QQC2.CheckBox {
            id: discoveryCheck
            Kirigami.FormData.label: i18n("mDNS Discovery:")
            text: i18n("Automatically discover Key Lights (_elg._tcp.local.)")
            checked: true
            onToggled: {
                if (!page._loading) {
                    page.unsavedChanges = true;
                    page.configurationChanged();
                }
            }
        }

        QQC2.RadioButton {
            id: hideRadio
            Kirigami.FormData.label: i18n("When Discovery Disabled:")
            text: i18n("Hide discovered-only lights")
            enabled: !discoveryCheck.checked
            checked: true
            onToggled: {
                if (!page._loading) {
                    page.unsavedChanges = true;
                    page.configurationChanged();
                }
            }
        }

        QQC2.RadioButton {
            id: dimRadio
            text: i18n("Show discovered-only lights dimmed")
            enabled: !discoveryCheck.checked
            onToggled: {
                if (!page._loading) {
                    page.unsavedChanges = true;
                    page.configurationChanged();
                }
            }
        }

        QQC2.Label {
            Layout.fillWidth: true
            wrapMode: Text.WordWrap
            text: i18n("Manually added IP lights always remain visible and active regardless of discovery settings.")
            font.pointSize: Kirigami.Theme.smallFont.pointSize
            color: Kirigami.Theme.disabledTextColor
        }
    }
}
