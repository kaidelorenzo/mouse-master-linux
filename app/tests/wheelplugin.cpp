// SPDX-License-Identifier: GPL-3.0-or-later
#include "wheelplugin.h"

#include <QCoreApplication>
#include <QFile>
#include <QTemporaryDir>

#define CHECK(expr) do { if (!(expr)) qFatal("Check failed: %s", #expr); } while (false)

int main(int argc, char **argv)
{
    QTemporaryDir home;
    CHECK(home.isValid());
    CHECK(qputenv("XDG_CONFIG_HOME", home.path().toUtf8()));
    QCoreApplication app(argc, argv);

    using namespace WheelPlugin;
    CHECK(path().startsWith(home.path() + '/'));
    CHECK(state() == State::Absent);
    CHECK(setInstalled(true).isEmpty());
    CHECK(state() == State::Installed);
    CHECK(setInstalled(true).isEmpty());
    CHECK(setInstalled(false).isEmpty());
    CHECK(state() == State::Absent);

    QFile custom(path());
    CHECK(custom.open(QIODevice::WriteOnly | QIODevice::NewOnly));
    CHECK(custom.write("-- custom") == 9);
    custom.close();
    CHECK(state() == State::Conflict);
    CHECK(!setInstalled(false).isEmpty());
    CHECK(!setInstalled(true).isEmpty());
    CHECK(custom.open(QIODevice::ReadOnly));
    CHECK(custom.readAll() == "-- custom");
    custom.close();
    CHECK(custom.remove());
    CHECK(QFile::link(home.filePath("missing"), path()));
    CHECK(state() == State::Conflict);
    CHECK(!setInstalled(true).isEmpty());
    CHECK(!setInstalled(false).isEmpty());
}
