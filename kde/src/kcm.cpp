#include "camerapicture.h"
#include "setup.h"

#include <KPluginFactory>
#include <KQuickConfigModule>

class FaceUnlockModule : public KQuickConfigModule
{
    Q_OBJECT
    Q_PROPERTY(Setup *setup READ setup CONSTANT)

public:
    FaceUnlockModule(QObject *parent, const KPluginMetaData &data)
        : KQuickConfigModule(parent, data)
        , m_setup(new Setup({QStringLiteral("pkexec"), QStringLiteral(FACE_SETUP)}, this))
    {
        qmlRegisterType<CameraPicture>("org.authface.settings", 1, 0, "CameraPicture");
        qmlRegisterAnonymousType<Setup>("org.authface.settings", 1);
        // Everything happens at once and with a password, so there is nothing to apply.
        setButtons(NoAdditionalButton);
    }

    Setup *setup() const { return m_setup; }

private:
    Setup *const m_setup;
};

K_PLUGIN_CLASS_WITH_JSON(FaceUnlockModule, "kcm_authface.json")

#include "kcm.moc"
