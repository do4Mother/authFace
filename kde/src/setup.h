#pragma once

#include <QImage>
#include <QList>
#include <QObject>
#include <QStringList>

class QProcess;

/**
 * Talks to face-setup, which runs as root and does all the work. This only passes on
 * what it says, and decides nothing.
 */
class Setup : public QObject
{
    Q_OBJECT
    /// registered, none, outdated, unreadable, unavailable, or empty before the answer.
    Q_PROPERTY(QString face READ face NOTIFY faceChanged)
    /// What runs: register, add, test, or empty.
    Q_PROPERTY(QString task READ task NOTIFY taskChanged)
    /// Empty until the password was accepted, then starting, find, straight, circle or saving.
    Q_PROPERTY(QString stage READ stage NOTIFY stateChanged)
    Q_PROPERTY(QString problem READ problem NOTIFY stateChanged)
    Q_PROPERTY(qreal headX READ headX NOTIFY stateChanged)
    Q_PROPERTY(qreal headY READ headY NOTIFY stateChanged)
    Q_PROPERTY(QList<bool> directions READ directions NOTIFY stateChanged)
    Q_PROPERTY(bool canFinish READ canFinish NOTIFY stateChanged)
    Q_PROPERTY(QImage picture READ picture NOTIFY pictureChanged)

public:
    /// @p command starts face-setup. The word for what to do is added to it.
    explicit Setup(const QStringList &command, QObject *parent = nullptr);
    ~Setup() override;

    QString face() const { return m_face; }
    QString task() const { return m_task; }
    QString stage() const { return m_state.stage; }
    QString problem() const { return m_state.problem; }
    qreal headX() const { return m_state.headX; }
    qreal headY() const { return m_state.headY; }
    QList<bool> directions() const { return m_state.directions; }
    bool canFinish() const { return m_state.canFinish; }
    QImage picture() const { return m_picture; }

    /// Asks again whether a face is registered.
    Q_INVOKABLE void refresh();
    /// @p task is register, add or test. Does nothing while another one runs.
    Q_INVOKABLE void start(const QString &task);
    /// Does nothing while it saves.
    Q_INVOKABLE void stop();
    Q_INVOKABLE void straightOnly();
    Q_INVOKABLE void finish();

Q_SIGNALS:
    void faceChanged();
    void taskChanged();
    void stateChanged();
    void pictureChanged();
    /// @p result is what face-setup said, or not-allowed or not-started.
    void ended(const QString &task, const QString &result);

private:
    struct State {
        QString stage;
        QString problem;
        qreal headX = 0;
        qreal headY = 0;
        QList<bool> directions = QList<bool>(8, false);
        bool canFinish = false;
    };

    void read();
    void readLine(const QByteArray &line);
    void broken();
    void done(int code);
    void letGo(QProcess *process);

    const QStringList m_command;
    QString m_face;
    QString m_task;
    QString m_result;
    State m_state;
    QImage m_picture;
    QByteArray m_buffer;
    int m_pictureSize = 0;
    QProcess *m_process = nullptr;
    QProcess *m_status = nullptr;
};
