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
        var mode = anyOffRadio.checked ? "any_off" : "any_on";
        _runCtl(["settings-set", "--master-power-mode", mode]);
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
                    anyOnRadio.checked = resp.settings.master_power_mode !== "any_off";
                    anyOffRadio.checked = resp.settings.master_power_mode === "any_off";
                    page.unsavedChanges = false;
                    page._loading = false;
                } else if (!resp.ok) {
                    page._errorText = resp.error || i18n("Failed to update settings");
                }
            } catch (e) {
                page._errorText = errRaw || raw;
            }
        }
    }

    Component.onCompleted: _runCtl(["settings-get"])

    QQC2.ButtonGroup {
        id: masterModeGroup
        buttons: [anyOnRadio, anyOffRadio]
    }

    Kirigami.FormLayout {
        Kirigami.InlineMessage {
            Layout.fillWidth: true
            visible: page._errorText.length > 0
            type: Kirigami.MessageType.Error
            text: page._errorText
        }

        QQC2.RadioButton {
            id: anyOnRadio
            Kirigami.FormData.label: i18n("Master Toggle All:")
            text: i18n("Any On (turn ON lights off, or all on if none are on)")
            checked: true
            onToggled: {
                if (!page._loading) {
                    page.unsavedChanges = true;
                    page.configurationChanged();
                }
            }
        }

        QQC2.RadioButton {
            id: anyOffRadio
            text: i18n("Any Off (turn OFF lights on, or all off if all are on)")
            onToggled: {
                if (!page._loading) {
                    page.unsavedChanges = true;
                    page.configurationChanged();
                }
            }
        }

        QQC2.Button {
            Kirigami.FormData.label: i18n("Defaults:")
            text: i18n("Reset All Settings to Defaults")
            icon.name: "edit-undo"
            onClicked: page._runCtl(["settings-reset"])
        }
    }
}
