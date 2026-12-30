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
        _runCtl([
            "settings-set",
            "--batch-interval-ms", String(batchSpin.value),
            "--min-device-spacing-ms", String(spacingSpin.value),
            "--http-timeout-s", String((timeoutSpin.value / 10.0).toFixed(1))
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
                    batchSpin.value = resp.settings.batch_interval_ms || 50;
                    spacingSpin.value = resp.settings.min_device_spacing_ms || 100;
                    timeoutSpin.value = Math.round((resp.settings.http_timeout_s || 2.0) * 10);
                    page.unsavedChanges = false;
                    page._loading = false;
                } else if (!resp.ok) {
                    page._errorText = resp.error || i18n("Failed to update performance settings");
                }
            } catch (e) {
                page._errorText = errRaw || raw;
            }
        }
    }

    Component.onCompleted: _runCtl(["settings-get"])

    Kirigami.FormLayout {
        Kirigami.InlineMessage {
            Layout.fillWidth: true
            visible: page._errorText.length > 0
            type: Kirigami.MessageType.Error
            text: page._errorText
        }

        QQC2.SpinBox {
            id: batchSpin
            Kirigami.FormData.label: i18n("Slider Batch Interval (ms):")
            from: 10
            to: 1000
            stepSize: 10
            value: 50
            onValueModified: {
                if (!page._loading) {
                    page.unsavedChanges = true;
                    page.configurationChanged();
                }
            }
        }

        QQC2.SpinBox {
            id: spacingSpin
            Kirigami.FormData.label: i18n("Min Per-Device Spacing (ms):")
            from: 20
            to: 2000
            stepSize: 10
            value: 100
            onValueModified: {
                if (!page._loading) {
                    page.unsavedChanges = true;
                    page.configurationChanged();
                }
            }
        }

        QQC2.SpinBox {
            id: timeoutSpin
            Kirigami.FormData.label: i18n("HTTP Timeout:")
            from: 5
            to: 300
            stepSize: 5
            value: 20
            editable: false
            textFromValue: function(value) { return (value / 10.0).toFixed(1) + " s"; }
            valueFromText: function(text) {
                var parsed = parseFloat(String(text).replace(/[^\d.]/g, ""));
                return isNaN(parsed) ? timeoutSpin.value : Math.round(parsed * 10);
            }
            onValueModified: {
                if (!page._loading) {
                    page.unsavedChanges = true;
                    page.configurationChanged();
                }
            }
        }
    }
}
