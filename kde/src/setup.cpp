#include "setup.h"

#include <QProcess>

#include <cmath>
#include <cstring>

namespace
{
constexpr int LongestLine = 200;
constexpr int LargestPicture = 1024;
// pkexec's own exit codes.
constexpr int Dismissed = 126;

qreal position(const QByteArray &word)
{
    const qreal number = word.toDouble();
    return std::isfinite(number) ? qBound(-1.0, number, 1.0) : 0;
}
}

Setup::Setup(const QStringList &command, QObject *parent)
    : QObject(parent)
    , m_command(command)
{
}

Setup::~Setup()
{
    letGo(m_process);
    letGo(m_status);
}

/// Leaves a program to end by itself. It runs as root, so it cannot be killed, and
/// QProcess would wait for it. It ends because its input does.
void Setup::letGo(QProcess *process)
{
    if (!process) {
        return;
    }
    process->disconnect(this);
    process->setParent(nullptr);
    if (process->state() == QProcess::NotRunning) {
        process->deleteLater();
        return;
    }
    connect(process, &QProcess::finished, process, &QObject::deleteLater);
    process->closeWriteChannel();
    // Works only while pkexec is still asking for the password, and closes the prompt.
    process->terminate();
}

void Setup::refresh()
{
    if (m_status) {
        return;
    }
    m_status = new QProcess(this);
    const auto answer = [this](const QString &face) {
        m_status->deleteLater();
        m_status = nullptr;
        if (m_face != face) {
            m_face = face;
            Q_EMIT faceChanged();
        }
    };
    connect(m_status, &QProcess::finished, this, [this, answer](int code) {
        const QByteArray line = m_status->readAllStandardOutput().trimmed();
        const QString face = QString::fromLatin1(line.mid(int(strlen("status "))));
        const bool known = QStringList{QStringLiteral("registered"), QStringLiteral("none"),
                                       QStringLiteral("outdated"), QStringLiteral("unreadable")}.contains(face);
        answer(code == 0 && line.startsWith("status ") && known ? face : QStringLiteral("unavailable"));
    });
    connect(m_status, &QProcess::errorOccurred, this, [answer](QProcess::ProcessError error) {
        if (error == QProcess::FailedToStart) {
            answer(QStringLiteral("unavailable"));
        }
    });
    m_status->start(m_command.first(), m_command.mid(1) << QStringLiteral("status"), QIODevice::ReadOnly);
}

void Setup::start(const QString &task)
{
    if (m_process) {
        return;
    }
    m_state = State();
    m_result.clear();
    m_buffer.clear();
    m_pictureSize = 0;
    m_picture = QImage();
    m_task = task;

    m_process = new QProcess(this);
    m_process->setProcessChannelMode(QProcess::ForwardedErrorChannel);
    connect(m_process, &QProcess::readyReadStandardOutput, this, &Setup::read);
    connect(m_process, &QProcess::finished, this, [this](int code, QProcess::ExitStatus status) {
        read();
        done(status == QProcess::NormalExit ? code : -1);
    });
    connect(m_process, &QProcess::errorOccurred, this, [this](QProcess::ProcessError error) {
        if (error == QProcess::FailedToStart) {
            done(-1);
        }
    });
    Q_EMIT taskChanged();
    Q_EMIT stateChanged();
    Q_EMIT pictureChanged();
    m_process->start(m_command.first(), m_command.mid(1) << task);
}

void Setup::stop()
{
    // While it saves it is too late. It takes a moment, and then says how it went.
    if (!m_process || m_state.stage == QLatin1String("saving")) {
        return;
    }
    letGo(m_process);
    m_process = nullptr;
    m_result = QStringLiteral("cancelled");
    done(-1);
}

void Setup::straightOnly()
{
    if (m_process) {
        m_process->write("straight-only\n");
    }
}

void Setup::finish()
{
    if (m_process) {
        m_process->write("finish\n");
    }
}

void Setup::done(int code)
{
    if (m_process) {
        m_process->disconnect(this);
        m_process->deleteLater();
        m_process = nullptr;
    }
    if (m_result.isEmpty()) {
        if (m_state.stage == QLatin1String("saving")) {
            m_result = QStringLiteral("unknown");
        } else if (!m_state.stage.isEmpty()) {
            // It had started, and ended without a word.
            m_result = QStringLiteral("error");
        } else {
            m_result = code == Dismissed ? QStringLiteral("not-allowed") : QStringLiteral("not-started");
        }
    }
    const QString task = m_task;
    m_task.clear();
    m_picture = QImage();
    Q_EMIT ended(task, m_result);
    Q_EMIT taskChanged();
    Q_EMIT pictureChanged();
    refresh();
}

void Setup::read()
{
    if (!m_process) {
        return;
    }
    m_buffer += m_process->readAllStandardOutput();
    while (m_process) {
        if (m_pictureSize > 0) {
            const qsizetype bytes = qsizetype(m_pictureSize) * m_pictureSize;
            if (m_buffer.size() < bytes) {
                return;
            }
            QImage picture(m_pictureSize, m_pictureSize, QImage::Format_Grayscale8);
            for (int y = 0; y < m_pictureSize; ++y) {
                memcpy(picture.scanLine(y), m_buffer.constData() + qsizetype(y) * m_pictureSize, m_pictureSize);
            }
            m_buffer.remove(0, bytes);
            m_pictureSize = 0;
            m_picture = picture;
            Q_EMIT pictureChanged();
            continue;
        }
        const qsizetype end = m_buffer.indexOf('\n');
        if (end > LongestLine || (end < 0 && m_buffer.size() > LongestLine)) {
            return broken();
        }
        if (end < 0) {
            return;
        }
        const QByteArray line = m_buffer.left(end);
        m_buffer.remove(0, end + 1);
        readLine(line);
    }
}

void Setup::readLine(const QByteArray &line)
{
    const QList<QByteArray> words = line.split(' ');
    if (line == "start") {
        m_state.stage = QStringLiteral("starting");
        Q_EMIT stateChanged();
    } else if (line == "saving") {
        // Once this is answered, nobody can cancel.
        m_state.stage = QStringLiteral("saving");
        m_process->write("save\n");
        Q_EMIT stateChanged();
    } else if (words.first() == "picture" && words.size() == 2) {
        bool number = false;
        const int size = words[1].toInt(&number);
        if (!number || size < 1 || size > LargestPicture) {
            return broken();
        }
        m_pictureSize = size;
    } else if (words.first() == "state" && words.size() == 7 && words[5].size() == 8) {
        State state;
        state.stage = QString::fromLatin1(words[1]);
        state.problem = words[2] == "-" ? QString() : QString::fromLatin1(words[2]);
        state.headX = position(words[3]);
        state.headY = position(words[4]);
        for (int i = 0; i < 8; ++i) {
            state.directions[i] = words[5][i] == '1';
        }
        state.canFinish = words[6] == "1";
        m_state = state;
        Q_EMIT stateChanged();
    } else if (words.first() == "end" && words.size() == 2) {
        m_result = QString::fromLatin1(words[1]);
    } else {
        broken();
    }
}

/// It said something this page does not understand, perhaps after half an update.
void Setup::broken()
{
    letGo(m_process);
    m_process = nullptr;
    m_result = m_state.stage == QLatin1String("saving") ? QStringLiteral("unknown") : QStringLiteral("error");
    done(-1);
}
