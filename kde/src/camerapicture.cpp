#include "camerapicture.h"

#include <QPainter>

void CameraPicture::setPicture(const QImage &picture)
{
    m_picture = picture;
    Q_EMIT pictureChanged();
    update();
}

void CameraPicture::paint(QPainter *painter)
{
    // As dark as the infrared camera's own background, until the first picture is there.
    painter->fillRect(boundingRect(), QColor(0x20, 0x20, 0x20));
    if (!m_picture.isNull()) {
        painter->setRenderHint(QPainter::SmoothPixmapTransform);
        painter->drawImage(boundingRect(), m_picture);
    }
}
