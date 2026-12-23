#include <QQmlEngine>
#include <QtQuickTest>

#include "camerapicture.h"

class Types : public QObject
{
    Q_OBJECT
public Q_SLOTS:
    void qmlEngineAvailable(QQmlEngine *) { qmlRegisterType<CameraPicture>("org.authface.settings", 1, 0, "CameraPicture"); }
};

QUICK_TEST_MAIN_WITH_SETUP(page, Types)
#include "page_test.moc"
