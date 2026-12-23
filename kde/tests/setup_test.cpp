#include "setup.h"

#include <QElapsedTimer>
#include <QFile>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QTest>

class SetupTest : public QObject
{
    Q_OBJECT

    static QStringList pretend(const char *what) { return {QStringLiteral(PRETEND), QString::fromLatin1(what)}; }

    /// How it ends for a pretend program.
    static QString result(const char *what)
    {
        Setup setup(pretend(what));
        QSignalSpy ended(&setup, &Setup::ended);
        setup.start(QStringLiteral("register"));
        if (!ended.wait(5000)) {
            return QStringLiteral("(did not end)");
        }
        return setup.task().isEmpty() ? ended[0][1].toString() : QStringLiteral("(still busy)");
    }

private Q_SLOTS:
    void passesOnWhatItSays()
    {
        Setup setup(pretend("whole"));
        QSignalSpy ended(&setup, &Setup::ended);
        QSignalSpy pictures(&setup, &Setup::pictureChanged);
        setup.start(QStringLiteral("add"));
        QCOMPARE(setup.task(), QStringLiteral("add"));
        QTRY_COMPARE(setup.stage(), QStringLiteral("circle"));
        QCOMPARE(setup.problem(), QStringLiteral("keep-moving"));
        QCOMPARE(setup.headX(), 0.5);
        QCOMPARE(setup.headY(), -0.25);
        QCOMPARE(setup.directions(), (QList<bool>{true, false, false, false, false, false, false, true}));
        QVERIFY(setup.canFinish());
        QCOMPARE(setup.picture().size(), QSize(240, 240));
        QCOMPARE(qGray(setup.picture().pixel(100, 100)), 64);
        QVERIFY(ended.wait());
        QCOMPARE(ended[0], (QList<QVariant>{QStringLiteral("add"), QStringLiteral("registered")}));
        QCOMPARE(pictures.size(), 4); // none, two, none
        QVERIFY(setup.picture().isNull());
        QTRY_COMPARE(setup.face(), QStringLiteral("registered"));
    }

    void namesHowItEnded_data()
    {
        QTest::addColumn<QString>("expected");
        QTest::newRow("dismissed") << QStringLiteral("not-allowed");
        QTest::newRow("refused") << QStringLiteral("not-started");
        QTest::newRow("saves") << QStringLiteral("registered");
        QTest::newRow("dies-saving") << QStringLiteral("unknown");
        for (const char *name : {"crash", "silent", "garbage", "huge", "endless"}) {
            QTest::newRow(name) << QStringLiteral("error");
        }
    }
    void namesHowItEnded()
    {
        QFETCH(QString, expected);
        QCOMPARE(result(QTest::currentDataTag()), expected);
    }

    void aMissingProgramIsNamed()
    {
        Setup setup({QStringLiteral("/nonexistent")});
        QSignalSpy ended(&setup, &Setup::ended);
        setup.start(QStringLiteral("test"));
        QTRY_COMPARE(ended.size(), 1);
        QCOMPARE(ended[0][1].toString(), QStringLiteral("not-started"));
        QTRY_COMPARE(setup.face(), QStringLiteral("unavailable"));
    }

    void readsWhetherAFaceIsRegistered_data()
    {
        QTest::addColumn<QString>("expected");
        QTest::newRow("whole") << QStringLiteral("registered");
        QTest::newRow("outdated") << QStringLiteral("outdated");
        QTest::newRow("no-status") << QStringLiteral("unavailable");
        QTest::newRow("nonsense-status") << QStringLiteral("unavailable");
    }
    void readsWhetherAFaceIsRegistered()
    {
        QFETCH(QString, expected);
        Setup setup(pretend(QTest::currentDataTag()));
        QCOMPARE(setup.face(), QString());
        setup.refresh();
        setup.refresh();
        QTRY_COMPARE(setup.face(), expected);
    }

    void passesOnWhatTheUserAsks()
    {
        Setup setup(pretend("asks"));
        QSignalSpy ended(&setup, &Setup::ended);
        setup.straightOnly(); // nothing runs yet
        setup.start(QStringLiteral("register"));
        setup.start(QStringLiteral("test")); // one at a time
        setup.straightOnly();
        setup.finish();
        QVERIFY(ended.wait());
        QCOMPARE(ended[0], (QList<QVariant>{QStringLiteral("register"), QStringLiteral("straight-only+finish")}));
    }

    void stoppingAndLeavingEndTheProgram_data()
    {
        QTest::addColumn<bool>("leave");
        QTest::newRow("stop") << false;
        QTest::newRow("leave") << true;
    }
    void stoppingAndLeavingEndTheProgram()
    {
        QFETCH(bool, leave);
        QTemporaryDir dir;
        const QString mark = dir.filePath(QStringLiteral("mark"));
        // The word comes last, so the mark is passed through a shell.
        auto *setup = new Setup({QStringLiteral("/bin/sh"), QStringLiteral("-c"),
                                 QStringLiteral("exec '%1' waits \"$0\" '%2'").arg(QStringLiteral(PRETEND), mark)});
        QSignalSpy ended(setup, &Setup::ended);
        setup->start(QStringLiteral("register"));
        QTRY_COMPARE(setup->stage(), QStringLiteral("starting"));
        QElapsedTimer timer;
        timer.start();
        if (leave) {
            delete setup;
        } else {
            setup->stop();
            QCOMPARE(ended.size(), 1);
            QCOMPARE(ended[0][1].toString(), QStringLiteral("cancelled"));
            QVERIFY(setup->task().isEmpty());
        }
        QVERIFY2(timer.elapsed() < 500, "the settings would freeze");
        QTRY_VERIFY2(QFile::exists(mark), "the program goes on, with the camera");
        if (!leave) {
            delete setup;
        }
    }

    void stoppingIsTooLateWhileItSaves()
    {
        Setup setup(pretend("saves"));
        QSignalSpy ended(&setup, &Setup::ended);
        setup.start(QStringLiteral("register"));
        QTRY_COMPARE(setup.stage(), QStringLiteral("saving"));
        setup.stop();
        QCOMPARE(ended.size(), 0);
        QVERIFY(ended.wait());
        QCOMPARE(ended[0][1].toString(), QStringLiteral("registered"));
    }

    void stoppingClosesThePasswordPrompt()
    {
        Setup setup(pretend("asking-password"));
        QSignalSpy ended(&setup, &Setup::ended);
        setup.start(QStringLiteral("register"));
        QTest::qWait(100);
        QCOMPARE(setup.stage(), QString());
        setup.stop();
        QCOMPARE(ended[0][1].toString(), QStringLiteral("cancelled"));
        // It can start again at once.
        setup.start(QStringLiteral("register"));
        QCOMPARE(setup.task(), QStringLiteral("register"));
        setup.stop();
    }

    void wrongNumbersStayInRange()
    {
        Setup setup(pretend("bad-numbers"));
        setup.start(QStringLiteral("register"));
        QTRY_COMPARE(setup.stage(), QStringLiteral("circle"));
        QVERIFY(setup.headX() >= -1 && setup.headX() <= 1);
        QCOMPARE(setup.headY(), 1.0);
    }
};

QTEST_GUILESS_MAIN(SetupTest)
#include "setup_test.moc"
