import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import "texts.js" as Texts

// The page itself: whether a face is registered, and what can be done.
ColumnLayout {
    id: page

    required property var setup
    required property Component camera
    readonly property alias registerWindow: registering

    readonly property bool registered: setup.face === "registered"
    readonly property bool busy: setup.task !== ""
    // Of what ended last outside of the window: the test, or a refused password.
    property string message: ""
    property bool good: false

    spacing: Kirigami.Units.largeSpacing * 2

    function start(task) {
        message = "";
        setup.start(task);
    }

    Component.onCompleted: setup.refresh()

    Connections {
        target: page.setup
        function onEnded(task, result) {
            // The window shows its own results.
            if (registering.visible)
                return;
            page.good = result === "match" || result === "registered";
            page.message = result === "cancelled" ? "" : Texts.result(result);
            page.Accessible.announce(page.message);
        }
    }

    RegisterWindow {
        id: registering
        setup: page.setup
        camera: page.camera
        transientParent: page.Window.window
    }

    Kirigami.InlineMessage {
        Layout.fillWidth: true
        visible: page.setup.face === "unavailable"
        type: Kirigami.MessageType.Error
        text: "Face unlock could not be reached. Run deploy.sh and deploy-kde.sh of authFace again."
    }

    Kirigami.InlineMessage {
        Layout.fillWidth: true
        visible: page.message !== ""
        type: page.good ? Kirigami.MessageType.Positive : Kirigami.MessageType.Information
        text: page.message
    }

    component Row: RowLayout {
        id: row
        property alias title: title.text
        property alias detail: detail.text
        property alias button: button.text
        property alias available: button.enabled
        signal clicked()

        Layout.fillWidth: true
        spacing: Kirigami.Units.largeSpacing

        ColumnLayout {
            Layout.fillWidth: true
            spacing: 0
            QQC2.Label {
                id: title
                Layout.fillWidth: true
                wrapMode: Text.WordWrap
            }
            QQC2.Label {
                id: detail
                Layout.fillWidth: true
                visible: text !== ""
                wrapMode: Text.WordWrap
                font: Kirigami.Theme.smallFont
            }
        }
        QQC2.Button {
            id: button
            Accessible.description: title.text
            onClicked: row.clicked()
        }
    }

    Row {
        title: {
            switch (page.setup.face) {
            case "": return "Looking for your registered face";
            case "registered": return "Your face is registered";
            case "outdated": return "Your face was registered with an older version";
            case "unreadable": return "Your registered face cannot be read";
            case "unavailable": return "It is not known whether your face is registered";
            default: return "No face is registered. You unlock with your password.";
            }
        }
        detail: page.registered ? "Registering again replaces it once the new one is complete." : ""
        button: page.registered ? "Register again" : "Register your face"
        available: !page.busy && page.setup.face !== "" && page.setup.face !== "unavailable"
        onClicked: page.start("register")
    }

    Row {
        visible: page.registered
        title: "Glasses, or a new look"
        detail: "Keeps the registered face and adds to it. Every added look makes it a little easier for others to match too."
        button: "Add another look"
        available: !page.busy
        onClicked: page.start("add")
    }

    Row {
        visible: page.registered
        readonly property bool testing: page.setup.task === "test"
        title: testing && page.setup.stage !== "" ? "Look at the camera" : "Check that it recognises you"
        button: testing ? "Cancel" : "Test"
        available: testing || !page.busy
        onClicked: testing ? page.setup.stop() : page.start("test")
    }
}
