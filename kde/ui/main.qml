import QtQuick
import org.authface.settings
import org.kde.kcmutils as KCM
import org.kde.kirigami as Kirigami

KCM.SimpleKCM {
    id: root

    FacePage {
        setup: kcm.setup
        camera: Component {
            CameraPicture { picture: kcm.setup.picture }
        }
        anchors {
            left: parent?.left
            right: parent?.right
            margins: Kirigami.Units.gridUnit
        }
    }
}
