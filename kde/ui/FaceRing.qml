import QtQuick
import QtQuick.Effects
import QtQuick.Shapes
import org.kde.kirigami as Kirigami

// The camera picture with the ring of ticks round it. Draws what it is told and
// decides nothing: which direction is done comes from outside.
Item {
    id: ring

    // Where the head points, -1 to 1. Right and down are positive, as seen on screen.
    property real headX: 0
    property real headY: 0
    // Eight directions, clockwise from the top.
    property var directions: [false, false, false, false, false, false, false, false]
    property bool faceFound: false
    property bool dimmed: false
    property bool finished: false
    // 1 is the full length. 0 switches animations off.
    property real speed: 1
    default property alias picture: pictureHolder.data

    readonly property int tickCount: 48
    readonly property real reach: Math.min(width, height) / 2
    readonly property real pictureSize: reach * 1.5
    readonly property real tickStart: pictureSize / 2 + reach * 0.05
    readonly property real tickLength: reach * 0.075

    // The theme's green alone is too pale on light backgrounds, so it leans towards the
    // text colour.
    readonly property color accent: Kirigami.ColorUtils.linearInterpolation(
        Kirigami.Theme.positiveTextColor, Kirigami.Theme.textColor, 0.2)

    property real glideX: headX
    property real glideY: headY
    property real circle: faceFound ? 1 : 0
    property real closing: finished ? 1 : 0

    // Longer than the time between two camera pictures, so the ticks never stand still
    // while the head moves.
    Behavior on glideX { NumberAnimation { duration: 240 * ring.speed; easing.type: Easing.OutQuad } }
    Behavior on glideY { NumberAnimation { duration: 240 * ring.speed; easing.type: Easing.OutQuad } }
    Behavior on circle { NumberAnimation { duration: 400 * ring.speed; easing.type: Easing.InOutCubic } }
    Behavior on closing { NumberAnimation { duration: 250 * ring.speed; easing.type: Easing.InOutQuad } }

    Item {
        id: pictureHolder
        anchors.centerIn: parent
        width: ring.pictureSize
        height: width
        opacity: ring.finished ? 0 : ring.dimmed ? 0.35 : 1
        Behavior on opacity { NumberAnimation { duration: 150 * ring.speed } }
        layer.enabled: true
        layer.smooth: true
        layer.effect: MultiEffect {
            maskEnabled: true
            maskSource: pictureMask
            maskThresholdMin: 0.5
            maskSpreadAtMin: 1
        }
    }

    Item {
        id: pictureMask
        anchors.fill: pictureHolder
        visible: false
        layer.enabled: true
        layer.smooth: true
        Rectangle {
            anchors.fill: parent
            radius: width * (0.16 + 0.34 * ring.circle)
        }
    }

    // Corner marks, only while looking for the face.
    Repeater {
        model: 4
        Shape {
            required property int index
            readonly property real arm: ring.pictureSize * 0.14
            readonly property real bend: ring.pictureSize * 0.16
            anchors.centerIn: pictureHolder
            width: ring.pictureSize + ring.reach * 0.1
            height: width
            rotation: index * 90
            opacity: 1 - Math.min(1, ring.circle * 2)
            preferredRendererType: Shape.CurveRenderer
            ShapePath {
                strokeColor: Kirigami.Theme.textColor
                strokeWidth: Math.max(2, ring.reach * 0.018)
                fillColor: "transparent"
                capStyle: ShapePath.RoundCap
                startX: 0
                startY: bend + arm
                PathLine { x: 0; y: bend }
                PathArc { x: bend; y: 0; radiusX: bend; radiusY: bend }
                PathLine { x: bend + arm; y: 0 }
            }
        }
    }

    Repeater {
        model: ring.tickCount
        Item {
            id: spoke
            required property int index
            readonly property real turn: (index + 0.5) * 360 / ring.tickCount
            readonly property int direction: Math.floor((index + 3) / 6) % 8
            readonly property bool done: ring.directions[direction] || ring.finished
            // How much the head points this way, 0 to 1.
            readonly property real towards: {
                const a = turn * Math.PI / 180;
                return Math.pow(Math.max(0, ring.glideX * Math.sin(a) - ring.glideY * Math.cos(a)), 3);
            }
            property real fill: done ? 1 : 0
            Behavior on fill {
                SequentialAnimation {
                    // From the middle of the direction outwards.
                    PauseAnimation { duration: Math.floor(Math.abs((spoke.index + 3) % 6 - 2.5)) * 45 * ring.speed }
                    NumberAnimation { duration: 250 * ring.speed; easing.type: Easing.OutBack }
                }
            }

            anchors.centerIn: parent
            rotation: turn
            opacity: Math.max(0, ring.circle * 2 - 1)
            visible: ring.closing < 1

            Rectangle {
                readonly property real open: ring.tickLength * (1 + 0.55 * spoke.fill + 0.7 * spoke.towards) * Math.max(0, ring.circle * 2 - 1)
                readonly property real joined: ring.reach * 0.035
                readonly property real thin: Math.max(2, ring.reach * 0.018)
                readonly property real wide: 2 * Math.PI * (ring.tickStart + joined) / ring.tickCount + 1
                width: thin + (wide - thin) * ring.closing
                height: open + (joined - open) * ring.closing
                radius: width / 2 * (1 - ring.closing)
                x: -width / 2
                y: -ring.tickStart - height
                antialiasing: true
                color: Kirigami.ColorUtils.linearInterpolation(
                    Kirigami.ColorUtils.linearInterpolation(Kirigami.Theme.backgroundColor, Kirigami.Theme.textColor, 0.6),
                    ring.accent, Math.max(0, Math.min(1, spoke.fill)))
            }
        }
    }

    // The joined ticks have corners. Once they meet, a true circle takes their place.
    Rectangle {
        anchors.centerIn: parent
        width: 2 * (ring.tickStart + ring.reach * 0.035)
        height: width
        radius: width / 2
        visible: ring.closing === 1
        color: "transparent"
        border.color: ring.accent
        border.width: ring.reach * 0.035
    }

    Shape {
        id: tick
        anchors.centerIn: parent
        width: ring.pictureSize * 0.42
        height: width
        visible: drawn > 0
        property real drawn: ring.finished ? 1 : 0
        Behavior on drawn {
            enabled: ring.finished
            SequentialAnimation {
                PauseAnimation { duration: 200 * ring.speed }
                NumberAnimation { duration: 300 * ring.speed; easing.type: Easing.OutCubic }
            }
        }
        preferredRendererType: Shape.CurveRenderer
        ShapePath {
            strokeColor: ring.accent
            strokeWidth: ring.reach * 0.055
            fillColor: "transparent"
            capStyle: ShapePath.RoundCap
            joinStyle: ShapePath.RoundJoin
            trim.end: tick.drawn
            startX: tick.width * 0.08
            startY: tick.height * 0.55
            PathLine { x: tick.width * 0.38; y: tick.height * 0.84 }
            PathLine { x: tick.width * 0.92; y: tick.height * 0.2 }
        }
    }
}
