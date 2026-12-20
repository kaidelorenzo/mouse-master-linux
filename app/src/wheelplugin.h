// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once

#include <QString>

namespace WheelPlugin {
enum class State { Absent, Installed, Conflict };

QString path();
State state();
/// Empty on success. Only an exact copy of the bundled plugin can be removed.
QString setInstalled(bool enabled);
}
