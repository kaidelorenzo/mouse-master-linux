# The source RPM helper records the exact Git snapshot here.
%global snapshot 0
%global appid io.github.burakgon.MouseMaster

Name:           mouse-master
Version:        0.1.0
Release:        1.%{snapshot}%{?dist}
Summary:        Configure Logitech mice on Linux
# Application, Lucide icons, and linked Rust crates (see %%cargo_license_summary).
License:        GPL-3.0-or-later AND ISC AND MIT AND MPL-2.0 AND Unicode-3.0 AND CC0-1.0
URL:            https://github.com/burakgon/mouse-master-linux
Source0:        %{name}.tar.gz
Source1:        %{name}-vendor.tar.gz

BuildRequires:  cargo-rpm-macros
BuildRequires:  cargo
BuildRequires:  rust >= 1.85
BuildRequires:  cmake
BuildRequires:  make
BuildRequires:  gcc-c++
BuildRequires:  cmake(Qt6QuickControls2)
BuildRequires:  cmake(Qt6Svg)
BuildRequires:  pkgconfig(libudev)
BuildRequires:  systemd-rpm-macros
BuildRequires:  desktop-file-utils
Requires:       qt6-qtdeclarative
Requires:       qt6-qtsvg
Requires:       hicolor-icon-theme
Requires:       systemd-udev
%{?systemd_requires}

%description
Mouse Master configures Logitech mice with a Qt desktop app, a command-line
client and a per-user service. It supports button remapping, gestures,
scrolling and application-specific profiles.

%prep
%autosetup -n %{name} -a 1
%cargo_prep -v vendor
cp app/icons/lucide/LICENSE LICENSE.lucide

%build
# Keep the symbols for RPM's debuginfo extraction.
export CARGO_PROFILE_RELEASE_STRIP=false
%cmake -DUDEV_RULES_DIR=%{_udevrulesdir} -DSYSTEMD_USER_UNIT_DIR=%{_userunitdir}
%cmake_build
%cargo_license_summary
%cargo_vendor_manifest

%install
%cmake_install

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/%{appid}.desktop
cargo test --frozen --workspace
if test -f %{_vpath_builddir}/CTestTestfile.cmake; then
%ctest
fi

%post
%systemd_user_post mouse-master.service

%preun
%systemd_user_preun mouse-master.service

%postun
%systemd_user_postun_with_restart mouse-master.service

%files
%license LICENSE LICENSE.lucide cargo-vendor.txt
%doc README.md docs/configuration.md
%{_bindir}/mouse-master
%{_bindir}/mouse-masterd
%{_bindir}/mouse-masterctl
%{_userunitdir}/mouse-master.service
%{_udevrulesdir}/70-mouse-master.rules
%{_datadir}/mouse-master/
%{_datadir}/dbus-1/services/%{appid}.Daemon.service
%{_datadir}/applications/%{appid}.desktop
%{_datadir}/icons/hicolor/scalable/apps/%{appid}.svg
%{_metainfodir}/%{appid}.metainfo.xml

%changelog
* Sun Dec 20 2026 Mouse Master contributors - 0.1.0-1
- Package the desktop app, user service, CLI and device rules.
