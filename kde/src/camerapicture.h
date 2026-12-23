#pragma once

#include <QImage>
#include <QQuickPaintedItem>

/// Shows a picture that changes several times a second.
class CameraPicture : public QQuickPaintedItem
{
    Q_OBJECT
    Q_PROPERTY(QImage picture READ picture WRITE setPicture NOTIFY pictureChanged)

public:
    using QQuickPaintedItem::QQuickPaintedItem;

    QImage picture() const { return m_picture; }
    void setPicture(const QImage &picture);
    void paint(QPainter *painter) override;

Q_SIGNALS:
    void pictureChanged();

private:
    QImage m_picture;
};
