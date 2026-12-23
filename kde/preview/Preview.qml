import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import "../ui"

// Shows the registration window with a pretend head. Uses no camera and saves nothing.
QQC2.ApplicationWindow {
    id: window
    width: Kirigami.Units.gridUnit * 28
    height: Kirigami.Units.gridUnit * 38
    minimumWidth: Kirigami.Units.gridUnit * 18
    minimumHeight: Kirigami.Units.gridUnit * 24
    visible: true
    title: "Register your face (preview)"
    color: Kirigami.Theme.backgroundColor

    property alias page: page
    property alias how: how
    property alias situation: situation
    property alias pace: pace

    property int step: 0
    property var held: [0, 0, 0, 0, 0, 0, 0, 0]
    property bool straightOnly: false
    // Where the pretend head points now. The page only learns it once per picture.
    property real aimX: 0
    property real aimY: 0

    readonly property var situations: [
        { name: "Nothing wrong" },
        { name: "No face", text: "Place your face in the frame", away: true },
        { name: "Too far away", text: "Move closer" },
        { name: "Bad light", text: "The camera cannot see your face clearly. Try other light." },
        { name: "Two faces", text: "Only one person can be in view" },
        { name: "Turned too far", text: "Turn back a little" },
        { name: "Stopped moving", text: "Keep moving your head until the ring is full" },
        { name: "Not the same face", text: "This does not look like the same face. Start again.", stops: true, retry: true },
        { name: "Camera in use", text: "Another program is using the camera. Close it and try again.", stops: true, retry: true },
        { name: "No camera", text: "No built-in infrared camera was found.", stops: true, retry: false },
        { name: "Password cancelled", text: "Nothing was changed.", stops: true, retry: true },
        { name: "Took too long", text: "This took too long. Your saved face was not changed.", stops: true, retry: true }
    ]
    readonly property var wrong: situations[situation.currentIndex]

    function restart() {
        situation.currentIndex = 0;
        step = 0;
        held = [0, 0, 0, 0, 0, 0, 0, 0];
        straightOnly = false;
        aimX = aimY = 0;
        page.headX = page.headY = 0;
        page.directions = [false, false, false, false, false, false, false, false];
        page.stage = "starting";
        page.forceActiveFocus();
    }

    // One tick is one usable camera picture, about 5 a second as on the laptop.
    Timer {
        interval: 200
        repeat: true
        running: page.stage !== "done"
        onTriggered: {
            if (window.wrong.stops) {
                page.failure = window.wrong.text;
                page.retryHelps = window.wrong.retry;
                page.stage = "failed";
                return;
            }
            if (page.stage === "failed" || window.wrong.text)
                return;
            window.step++;
            if (page.stage === "starting") {
                if (window.step > 4) { page.stage = "find"; window.step = 0; }
            } else if (page.stage === "find") {
                if (window.step > 6) { page.stage = "straight"; window.step = 0; }
            } else if (page.stage === "straight") {
                if (window.step > 6) { page.stage = window.straightOnly ? "done" : "circle"; window.step = 0; }
            } else if (page.stage === "circle") {
                if (how.currentIndex === 0) {
                    const a = window.step * 0.16;
                    const out = Math.min(1, window.step / 4);
                    window.aimX = Math.sin(a) * out;
                    window.aimY = -Math.cos(a) * out;
                }
                page.headX = window.aimX;
                page.headY = window.aimY;
                window.see();
            }
        }
    }

    // Two pictures for each direction, then it is done.
    function see() {
        if (Math.hypot(page.headX, page.headY) < 0.6)
            return;
        const turn = Math.atan2(page.headX, -page.headY) * 180 / Math.PI;
        const d = (Math.round(turn / 45) + 8) % 8;
        held[d]++;
        if (held[d] === 2) {
            page.directions = page.directions.map((was, i) => was || i === d);
            if (page.directionsDone === 8) {
                page.headX = page.headY = 0;
                page.stage = "done";
            }
        }
    }

    header: QQC2.ToolBar {
        contentItem: ColumnLayout {
            QQC2.Label {
                Layout.fillWidth: true
                wrapMode: Text.WordWrap
                text: "Preview with a pretend head. The camera is off and nothing is saved."
            }
            GridLayout {
                Layout.fillWidth: true
                columns: 2
                QQC2.Label { text: "Head:"; Accessible.ignored: true }
                QQC2.ComboBox {
                    id: how
                    Layout.fillWidth: true
                    model: ["Moves by itself", "Follows the mouse"]
                    Accessible.name: "Head"
                }
                QQC2.Label { text: "Problem:"; Accessible.ignored: true }
                QQC2.ComboBox {
                    id: situation
                    Layout.fillWidth: true
                    model: window.situations.map(s => s.name)
                    Accessible.name: "Problem"
                    // The same picture goes on once a stop is taken back.
                    onActivated: if (page.stage === "failed" && !window.wrong.stops) {
                        const chosen = currentIndex;
                        window.restart();
                        currentIndex = chosen;
                    }
                }
                QQC2.Label { text: "Animation:"; Accessible.ignored: true }
                QQC2.ComboBox {
                    id: pace
                    Layout.fillWidth: true
                    model: ["Your KDE speed", "Full length", "Off"]
                    Accessible.name: "Animation"
                }
            }
            QQC2.Button { id: again; text: "Play again"; onClicked: window.restart() }
        }
    }

    RegisterFace {
        id: page
        anchors.fill: parent
        focus: true
        speed: [Kirigami.Units.longDuration / 200, 1, 0][pace.currentIndex]
        canFinish: directionsDone >= 5
        problem: window.wrong.stops ? "" : window.wrong.text ?? ""
        onCloseRequested: window.close()
        onRetryRequested: window.restart()
        onFinishRequested: { page.headX = page.headY = 0; page.stage = "done"; }
        onStraightOnlyRequested: {
            window.straightOnly = true;
            window.step = 0;
            page.headX = page.headY = 0;
            page.directions = [false, false, false, false, false, false, false, false];
            page.stage = "straight";
        }

        PretendHead {
            anchors.fill: parent
            headX: page.headX
            headY: page.headY
            shown: page.stage !== "starting" && !window.wrong.away
        }
    }

    HoverHandler {
        id: mouse
        target: null
        onPointChanged: if (how.currentIndex === 1) {
            const p = page.mapFromItem(null, point.scenePosition.x, point.scenePosition.y);
            const x = (p.x - page.width / 2) / (page.width * 0.35);
            const y = (p.y - page.height * 0.4) / (page.width * 0.35);
            const far = Math.max(1, Math.hypot(x, y));
            window.aimX = x / far;
            window.aimY = y / far;
        }
    }
}
