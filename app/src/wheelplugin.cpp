// SPDX-License-Identifier: GPL-3.0-or-later
#include "wheelplugin.h"

#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QStandardPaths>
#include <QTemporaryFile>

namespace {
QByteArray bundled()
{
    QFile file(QStringLiteral(":/data/libinput/90-mx-master-4-wheel.lua"));
    return file.open(QIODevice::ReadOnly) ? file.readAll() : QByteArray();
}
}

QString WheelPlugin::path()
{
    return QStandardPaths::writableLocation(QStandardPaths::GenericConfigLocation)
        + QStringLiteral("/libinput/plugins/90-mx-master-4-wheel.lua");
}

WheelPlugin::State WheelPlugin::state()
{
    const QFileInfo info(path());
    if (info.isSymLink()) {
        return State::Conflict;
    }
    if (!info.exists()) {
        return State::Absent;
    }
    const auto source = bundled();
    QFile file(info.filePath());
    if (!info.isFile() || source.isEmpty() || info.size() != source.size() || !file.open(QIODevice::ReadOnly)) {
        return State::Conflict;
    }
    return file.read(source.size()) == source ? State::Installed : State::Conflict;
}

QString WheelPlugin::setInstalled(bool enabled)
{
    const auto current = state();
    if (current == State::Conflict) {
        return QStringLiteral("A different file already exists at %1. It was left unchanged.").arg(path());
    }
    if (enabled == (current == State::Installed)) {
        return {};
    }
    if (!enabled) {
        QFile file(path());
        if (!file.remove()) {
            return QStringLiteral("Could not remove %1. %2").arg(path(), file.errorString());
        }
        return {};
    }

    const auto source = bundled();
    if (source.isEmpty()) {
        return QStringLiteral("The bundled wheel plugin is missing.");
    }
    if (!QDir().mkpath(QFileInfo(path()).absolutePath())) {
        return QStringLiteral("Could not create the libinput plugin directory.");
    }
    // Publish a complete file without replacing an existing user plugin.
    QTemporaryFile tmp(path() + QStringLiteral(".XXXXXX"));
    if (!tmp.open() || tmp.write(source) != source.size() || !tmp.flush() || !tmp.rename(path())) {
        return QStringLiteral("Could not install %1. %2").arg(path(), tmp.errorString());
    }
    tmp.setAutoRemove(false);
    return {};
}
