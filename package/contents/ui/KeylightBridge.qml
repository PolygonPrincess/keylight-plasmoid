import QtQuick
import org.kde.plasma.plasma5support as Plasma5Support

Item {
    id: bridge

    property bool connecting: true
    property bool daemonAvailable: false
    property string daemonInstanceId: ""
    property int revision: 0
    property bool masterOn: false
    property int onCount: 0
    property int totalCount: 0
    property int onlineCount: 0
    property int lightsCount: 0
    property var settings: ({})
    property string lastError: ""

    readonly property alias lightsModel: _lightsModel

    property int _reqCounter: 0
    property bool _watchInFlight: false
    property var _callbacks: ({})
    property var _pendingSet: ({})
    property var _inFlightSet: ({})

    ListModel {
        id: _lightsModel
    }

    function shellQuote(value) {
        return "'" + String(value).replace(/'/g, "'\\''") + "'";
    }

    function _makeCmd(args) {
        _reqCounter += 1;
        var quoted = [];
        for (var i = 0; i < args.length; ++i) {
            quoted.push(shellQuote(args[i]));
        }
        return "PATH=\"$HOME/.local/bin:$PATH\" _REQ=" + _reqCounter + " keylight-ctl " + quoted.join(" ");
    }

    function _toModelItem(item) {
        return {
            lightId: String(item.id || ""),
            displayName: String(item.display_name || ""),
            originalName: String(item.original_name || ""),
            customLabel: item.custom_label ? String(item.custom_label) : "",
            ip: String(item.ip || ""),
            port: Number(item.port || 9123),
            online: !!item.online,
            isManual: !!item.is_manual,
            isDiscovered: !!item.is_discovered,
            dimmed: !!item.dimmed,
            lightOn: !!item.on,
            brightness: Number(item.brightness || 1),
            temperature: Number(item.temperature || 143),
            kelvin: Number(item.kelvin || 7000),
            errorKind: item.error_kind ? String(item.error_kind) : "",
            errorMessage: item.error_message ? String(item.error_message) : ""
        };
    }

    function _reconcileLightsModel(nextLights) {
        var arr = nextLights || [];
        var wantedIds = {};
        var i;
        for (i = 0; i < arr.length; ++i) {
            wantedIds[String(arr[i].id || "")] = true;
        }

        // Remove lights no longer present (iterate backwards to preserve indices).
        for (i = _lightsModel.count - 1; i >= 0; --i) {
            var curId = _lightsModel.get(i).lightId;
            if (!wantedIds[curId]) {
                _lightsModel.remove(i);
            }
        }

        // Insert, reorder, or update changed properties in place.
        var roles = [
            "displayName", "originalName", "customLabel", "ip", "port",
            "online", "isManual", "isDiscovered", "dimmed", "lightOn",
            "brightness", "temperature", "kelvin", "errorKind", "errorMessage"
        ];

        for (var targetIdx = 0; targetIdx < arr.length; ++targetIdx) {
            var mapped = _toModelItem(arr[targetIdx]);
            var existingIdx = -1;
            for (var j = targetIdx; j < _lightsModel.count; ++j) {
                if (_lightsModel.get(j).lightId === mapped.lightId) {
                    existingIdx = j;
                    break;
                }
            }

            if (existingIdx === -1) {
                _lightsModel.insert(targetIdx, mapped);
            } else {
                if (existingIdx !== targetIdx) {
                    _lightsModel.move(existingIdx, targetIdx, 1);
                }
                var row = _lightsModel.get(targetIdx);
                for (var r = 0; r < roles.length; ++r) {
                    var key = roles[r];
                    if (row[key] !== mapped[key]) {
                        _lightsModel.setProperty(targetIdx, key, mapped[key]);
                    }
                }
            }
        }
        lightsCount = _lightsModel.count;
    }

    function _applySnapshot(snap) {
        if (!snap) {
            return;
        }
        var nextInstance = snap.daemon_instance_id ? String(snap.daemon_instance_id) : "";
        var nextRev = Number(snap.revision || 0);

        if (nextInstance.length > 0 && daemonInstanceId.length > 0 && nextInstance !== daemonInstanceId) {
            revision = 0;
        }
        if (revision > 0 && nextRev < revision) {
            return;
        }

        if (nextInstance.length > 0) {
            daemonInstanceId = nextInstance;
        }
        revision = nextRev;
        masterOn = !!snap.master_on;
        onCount = Number(snap.on_count || 0);
        totalCount = Number(snap.total_count || 0);
        onlineCount = Number(snap.online_count || 0);
        settings = snap.settings || ({});
        _reconcileLightsModel(snap.lights || []);
    }

    function _parseOutput(stdoutText, stderrText, exitCode) {
        var trimmed = (stdoutText || "").trim();
        var errTrimmed = (stderrText || "").trim();

        if (exitCode === 127 || errTrimmed.indexOf("command not found") !== -1 || errTrimmed.indexOf("not found") !== -1 && trimmed.length === 0) {
            return {
                ok: false,
                error_kind: "cli_missing",
                error: i18n("keylight-ctl binary not found in PATH (~/.local/bin)")
            };
        }

        if (trimmed.length === 0) {
            return {
                ok: false,
                error_kind: exitCode === 2 ? "daemon_unavailable" : "daemon_unavailable",
                error: errTrimmed || i18n("keylight-ctl returned no output")
            };
        }
        try {
            return JSON.parse(trimmed);
        } catch (e) {
            return {
                ok: false,
                error_kind: "internal",
                error: errTrimmed.length > 0 ? errTrimmed : trimmed
            };
        }
    }

    function _scheduleWatch(delayMs) {
        watchTimer.interval = delayMs;
        watchTimer.restart();
    }

    function _startSnapshot() {
        watchTimer.stop();
        if (_watchInFlight) {
            return;
        }
        _watchInFlight = true;
        watchSource.connectSource(_makeCmd(["snapshot"]));
    }

    function _startWatchOnce() {
        watchTimer.stop();
        if (_watchInFlight) {
            return;
        }
        _watchInFlight = true;
        watchSource.connectSource(_makeCmd(["watch-once", "--since", String(revision), "--timeout", "25"]));
    }

    function _runCommand(args, callback) {
        var cmd = _makeCmd(args);
        if (callback) {
            _callbacks[cmd] = callback;
        }
        cmdSource.connectSource(cmd);
    }

    function refresh() {
        // Always dispatch a live read-only refresh via cmdSource even if watch-once is blocked.
        _runCommand(["refresh"], function(resp) {
            connecting = false;
            if (resp.ok && resp.snapshot) {
                lastError = "";
            } else if (resp.error) {
                lastError = resp.error;
            }
        });
    }

    function toggle(id) {
        _runCommand(["toggle", id], function(resp) {
            if (!resp.ok && resp.error) {
                lastError = resp.error;
            } else {
                lastError = "";
            }
        });
    }

    function toggleAll(explicitState) {
        var args = ["toggle-all"];
        if (explicitState === true) {
            args.push("--on");
        } else if (explicitState === false) {
            args.push("--off");
        }
        _runCommand(args, function(resp) {
            if (!resp.ok && resp.error) {
                lastError = resp.error;
            } else {
                lastError = "";
            }
        });
    }

    function setLight(id, patch) {
        var cur = _pendingSet[id] || {};
        if (patch.on !== undefined) {
            cur.on = patch.on;
        }
        if (patch.brightness !== undefined) {
            cur.brightness = Math.round(patch.brightness);
        }
        if (patch.temperature !== undefined) {
            cur.temperature = Math.round(patch.temperature);
        }
        _pendingSet[id] = cur;
        _flushSet(id);
    }

    function _flushSet(id) {
        if (_inFlightSet[id]) {
            return;
        }
        var patch = _pendingSet[id];
        if (!patch) {
            return;
        }
        delete _pendingSet[id];
        _inFlightSet[id] = true;

        var args = ["set", id];
        if (patch.on !== undefined) {
            args.push("--on");
            args.push(patch.on ? "true" : "false");
        }
        if (patch.brightness !== undefined) {
            args.push("--brightness");
            args.push(String(patch.brightness));
        }
        if (patch.temperature !== undefined) {
            args.push("--temperature");
            args.push(String(patch.temperature));
        }

        _runCommand(args, function(resp) {
            delete _inFlightSet[id];
            if (!resp.ok && resp.error) {
                lastError = resp.error;
            }
            if (_pendingSet[id]) {
                _flushSet(id);
            }
        });
    }

    function addManual(ip, port, name, force, callback) {
        var args = ["add-manual", ip, "--port", String(port || 9123)];
        if (name && name.trim().length > 0) {
            args.push("--name");
            args.push(name.trim());
        }
        if (force) {
            args.push("--force");
        }
        _runCommand(args, callback);
    }

    function changeIp(id, ip, port, force, callback) {
        var args = ["change-ip", id, ip, "--port", String(port || 9123)];
        if (force) {
            args.push("--force");
        }
        _runCommand(args, callback);
    }

    function removeManual(id, callback) {
        _runCommand(["remove-manual", id], callback);
    }

    function retry(id, callback) {
        _runCommand(["retry", id], callback);
    }

    function rename(id, label, callback) {
        _runCommand(["rename", id, label], callback);
    }

    function resetLabel(id, callback) {
        _runCommand(["reset-label", id], callback);
    }

    Plasma5Support.DataSource {
        id: watchSource
        engine: "executable"
        onNewData: function(sourceName, data) {
            watchSource.disconnectSource(sourceName);
            bridge._watchInFlight = false;
            bridge.connecting = false;

            var resp = bridge._parseOutput(data["stdout"], data["stderr"], data["exit code"]);
            if (resp.ok && resp.snapshot) {
                bridge.daemonAvailable = true;
                bridge.lastError = "";
                bridge._applySnapshot(resp.snapshot);
                bridge._scheduleWatch(50);
            } else if (resp.error_kind === "daemon_unavailable" || resp.error_kind === "cli_missing") {
                bridge.daemonAvailable = false;
                bridge.lastError = resp.error || i18n("keylightd daemon is not running");
                bridge._scheduleWatch(2000);
            } else {
                bridge.daemonAvailable = true;
                bridge.lastError = resp.error || "";
                bridge._scheduleWatch(1000);
            }
        }
    }

    Plasma5Support.DataSource {
        id: cmdSource
        engine: "executable"
        onNewData: function(sourceName, data) {
            cmdSource.disconnectSource(sourceName);
            var cb = bridge._callbacks[sourceName];
            delete bridge._callbacks[sourceName];

            var resp = bridge._parseOutput(data["stdout"], data["stderr"], data["exit code"]);
            if (resp.ok && resp.snapshot) {
                bridge.daemonAvailable = true;
                bridge._applySnapshot(resp.snapshot);
            } else if (resp.error_kind === "daemon_unavailable" || resp.error_kind === "cli_missing") {
                bridge.daemonAvailable = false;
            }
            if (cb) {
                cb(resp);
            }
        }
    }

    Timer {
        id: watchTimer
        repeat: false
        onTriggered: {
            if (!bridge.daemonAvailable || bridge.revision === 0) {
                bridge._startSnapshot();
            } else {
                bridge._startWatchOnce();
            }
        }
    }

    Component.onCompleted: {
        _startSnapshot();
    }

    Component.onDestruction: {
        watchTimer.stop();
        _callbacks = ({});
        var i;
        var wSources = watchSource.connectedSources.slice();
        for (i = 0; i < wSources.length; ++i) {
            watchSource.disconnectSource(wSources[i]);
        }
        var cSources = cmdSource.connectedSources.slice();
        for (i = 0; i < cSources.length; ++i) {
            cmdSource.disconnectSource(cSources[i]);
        }
    }
}
