# Fedora RPMs

One RPM installs the desktop app, `mouse-masterd`, `mouse-masterctl`, the
systemd user unit, D-Bus activation, and the udev rules. The service runs
as the logged-in user. The rules grant the active local user access to
Logitech HID devices and to `/dev/uinput`, which allows input injection.

## Build locally

Use a Fedora development environment with Git, Cargo, tar, gzip, rpm-build,
cargo-rpm-macros, systemd-rpm-macros and mock. Run these commands from the
repository root with permission to use mock.

```sh
./packaging/fedora/build-srpm.sh
mock -r fedora-45-x86_64 --rebuild build/srpm/mouse-master-*.src.rpm
```

The helper packages the committed tree at `HEAD` and downloads the exact
dependencies in its `Cargo.lock`. Use a fresh output directory for each
build by passing it as the first argument. The source RPM contains both
archives. The binary build runs offline, checks the desktop entry, runs
the Rust tests and runs CTest when the checkout supplies Qt tests.

The RPM release includes the Git commit time and abbreviated hash. When
changing versions or dependencies, update the spec version and review the
license summary printed during the build.

## Build in COPR

Create a package from an SCM source using the [make srpm method](https://docs.copr.fedorainfracloud.org/user_documentation.html).
Use the Git URL and branch or tag containing both the desired application
code and these packaging files. Leave the subdirectory empty and use
`packaging/fedora/mouse-master.spec` for the spec path. Select a Fedora
chroot matching the destination system.

COPR runs `.copr/Makefile` in its disposable source builder. That target
installs build tools there. Use the helper above for local builds.

## Install

Choose the main RPM for your release and architecture. Run the command
for your system from the directory containing that RPM.

On Fedora Workstation, install with DNF.

```sh
sudo dnf install ./mouse-master-0*.x86_64.rpm
```

On Silverblue, layer the RPM on the host and reboot.

```sh
rpm-ostree install ./mouse-master-0*.x86_64.rpm
systemctl reboot
```

Reconnect the mouse or receiver if it was attached during installation.
Stop any development daemon before starting the installed service.
Enable the user service to start automatically at login.

```sh
systemctl --user enable --now mouse-master.service
```

An earlier manual copy of `70-mouse-master.rules` in `/etc/udev/rules.d`
takes precedence over the packaged file in `/usr/lib/udev/rules.d`.
Compare any local changes before removing the override.
