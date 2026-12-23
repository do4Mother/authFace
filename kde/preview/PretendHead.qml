import QtQuick

// A drawn head that stands in for the camera picture. Grey, like the infrared camera.
Rectangle {
    id: view
    property real headX: 0
    property real headY: 0
    property bool shown: true
    color: "#202020"

    Item {
        visible: view.shown
        anchors.fill: parent
        Rectangle { // shoulders
            width: parent.width * 0.8; height: width; radius: width / 2
            anchors.horizontalCenter: parent.horizontalCenter
            y: parent.height * 0.8
            color: "#6a6a6a"
        }
        Rectangle { // neck
            width: parent.width * 0.2; height: parent.height * 0.25
            anchors.horizontalCenter: parent.horizontalCenter
            y: parent.height * 0.65
            color: "#8c8c8c"
        }
        Rectangle { // head
            id: head
            width: parent.width * 0.42; height: parent.height * 0.56
            radius: width / 2
            x: (parent.width - width) / 2 + view.headX * parent.width * 0.03
            y: parent.height * 0.18 + view.headY * parent.height * 0.02
            color: "#b4b4b4"

            Repeater {
                model: [-1, 1]
                Rectangle { // eyes
                    required property int modelData
                    width: head.width * 0.13; height: width * 0.7; radius: height / 2
                    x: head.width * (0.5 + modelData * 0.2 + view.headX * 0.12) - width / 2
                    y: head.height * (0.42 + view.headY * 0.07)
                    color: "#303030"
                }
            }
            Rectangle { // nose
                width: head.width * 0.12; height: head.height * 0.18; radius: width / 2
                x: head.width * (0.5 + view.headX * 0.2) - width / 2
                y: head.height * (0.48 + view.headY * 0.11)
                color: "#d6d6d6"
            }
            Rectangle { // mouth
                width: head.width * 0.32; height: head.height * 0.03; radius: height / 2
                x: head.width * (0.5 + view.headX * 0.12) - width / 2
                y: head.height * (0.76 + view.headY * 0.07)
                color: "#505050"
            }
        }
    }
}
