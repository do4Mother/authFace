import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

// Everything inside the registration window.
FocusScope {
    id: page

    // starting, find, straight, circle, saving, done, or failed
    property string stage: "starting"
    // A passing problem: the picture dims, and it goes on when the problem is gone.
    property string problem: ""
    // Why it stopped, when stage is "failed".
    property string failure: ""
    property bool retryHelps: true
    property string doneText: "Your face is registered"
    property bool canFinish: false
    property alias headX: ring.headX
    property alias headY: ring.headY
    property alias directions: ring.directions
    property alias speed: ring.speed
    default property alias picture: ring.picture

    readonly property int directionsDone: directions.filter(d => d).length
    readonly property string instruction: {
        if (stage === "failed") return failure;
        if (stage === "done") return doneText;
        if (problem !== "") return problem;
        switch (stage) {
        case "find": return "Place your face in the frame";
        case "straight": return "Look straight at the camera";
        case "circle": return "Move your head slowly in a circle";
        case "saving": return "Saving";
        default: return "Starting the camera";
        }
    }

    signal closeRequested()
    signal retryRequested()
    signal straightOnlyRequested()
    signal finishRequested()

    onInstructionChanged: message.Accessible.announce(instruction)
    onDirectionsDoneChanged: if (stage === "circle" && directionsDone > 0)
        message.Accessible.announce(directionsDone + " of 8 directions")

    // A shortcut, so that it works wherever the focus is.
    Shortcut { sequences: [StandardKey.Cancel]; onActivated: page.closeRequested() }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Kirigami.Units.gridUnit
        spacing: Kirigami.Units.gridUnit

        FaceRing {
            id: ring
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.minimumHeight: Kirigami.Units.gridUnit * 8
            faceFound: ["straight", "circle", "saving", "done"].includes(page.stage)
            dimmed: page.problem !== "" || page.stage === "failed" || page.stage === "starting"
            finished: page.stage === "done"
            Accessible.role: Accessible.Graphic
            Accessible.name: "Camera picture"
        }

        Kirigami.Heading {
            id: message
            Layout.fillWidth: true
            // Two lines always, so the ring does not jump when the text changes.
            Layout.preferredHeight: Math.max(twoLines.height, implicitHeight)
            level: 2
            text: page.instruction
            horizontalAlignment: Text.AlignHCenter
            wrapMode: Text.WordWrap
            TextMetrics { id: line; font: message.font; text: "Ag" }
            Item { id: twoLines; height: line.height * 2.2 }
        }

        RowLayout {
            Layout.fillWidth: true
            QQC2.Button {
                id: cancel
                visible: page.stage !== "done" && page.stage !== "saving"
                text: page.stage === "failed" ? "Close" : "Cancel"
                onClicked: page.closeRequested()
            }
            Item { Layout.fillWidth: true }
            QQC2.Button {
                visible: !page.canFinish && (page.stage === "straight" || page.stage === "circle")
                text: "I cannot move my head"
                onClicked: page.straightOnlyRequested()
            }
            QQC2.Button {
                visible: page.canFinish && page.stage === "circle"
                text: "Finish"
                onClicked: page.finishRequested()
            }
            QQC2.Button {
                visible: page.stage === "failed" && page.retryHelps
                text: "Try again"
                onClicked: page.retryRequested()
            }
            QQC2.Button {
                id: done
                visible: page.stage === "done"
                text: "Done"
                onClicked: page.closeRequested()
                onVisibleChanged: if (visible) forceActiveFocus()
            }
        }
    }
}
