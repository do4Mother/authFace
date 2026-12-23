import QtQuick
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import "texts.js" as Texts

// Opens once the password was accepted, and shows what face-setup says.
QQC2.ApplicationWindow {
    id: window

    required property var setup
    // Shows the camera picture.
    required property Component camera
    // register or add
    property string task: ""
    property string result: ""

    width: Kirigami.Units.gridUnit * 26
    height: Kirigami.Units.gridUnit * 30
    minimumWidth: Kirigami.Units.gridUnit * 18
    minimumHeight: Kirigami.Units.gridUnit * 18
    modality: Qt.WindowModal
    flags: Qt.Dialog
    title: task === "add" ? "Add another look" : "Register your face"
    color: Kirigami.Theme.backgroundColor

    onClosing: if (setup.task === task && task !== "")
        setup.stop()

    Connections {
        target: window.setup
        function onStateChanged() {
            const task = window.setup.task;
            if ((task !== "register" && task !== "add") || window.setup.stage === "")
                return;
            if (!window.visible || window.result !== "") {
                window.task = task;
                window.result = "";
                window.show();
                window.requestActivate();
                face.forceActiveFocus();
            }
        }
        function onEnded(task, result) {
            if (window.visible && task === window.task)
                window.result = result;
        }
    }

    RegisterFace {
        id: face
        anchors.fill: parent
        focus: true
        speed: Kirigami.Units.longDuration / 200
        stage: window.result === "" ? (window.setup.stage || "starting")
            : window.result === "registered" ? "done" : "failed"
        problem: Texts.problem(window.setup.problem)
        failure: Texts.result(window.result)
        retryHelps: Texts.canRetry(window.result)
        doneText: window.task === "add" ? "The new look is added" : "Your face is registered"
        headX: stage === "circle" ? window.setup.headX : 0
        headY: stage === "circle" ? window.setup.headY : 0
        directions: window.setup.directions
        canFinish: window.setup.canFinish
        onCloseRequested: window.close()
        onRetryRequested: window.setup.start(window.task)
        onStraightOnlyRequested: window.setup.straightOnly()
        onFinishRequested: window.setup.finish()

        Loader {
            anchors.fill: parent
            sourceComponent: window.camera
        }
    }
}
