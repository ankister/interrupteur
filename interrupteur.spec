%global debug_package %{nil}
%global id io.github.ankister.Interrupteur

Name:           interrupteur
Version:        %{?version_app}%{!?version_app:1.0.0}
Release:        1%{?dist}
Summary:        Allumer et éteindre ce PC depuis Home Assistant
License:        MIT
URL:            https://github.com/ankister/interrupteur
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  gcc
BuildRequires:  pkgconfig(gtk4) >= 4.12
BuildRequires:  pkgconfig(libadwaita-1) >= 1.5
BuildRequires:  pkgconfig(openssl)
BuildRequires:  systemd-rpm-macros
BuildRequires:  desktop-file-utils
BuildRequires:  libappstream-glib

Requires:       NetworkManager
Requires:       ethtool
Requires:       iw
Requires:       polkit
Requires:       hicolor-icon-theme
%{?systemd_requires}

%description
Interrupteur crée dans Home Assistant un interrupteur pour ce PC : il l'allume
par le réseau (Wake-on-LAN) et l'éteint, avec un délai pour annuler. Un service
système garde la liaison, même sans session ouverte.

%prep
%autosetup

%build
cargo build --release --locked

%check
cargo test --release --locked
desktop-file-validate data/%{id}.desktop
appstream-util validate-relax --nonet data/%{id}.metainfo.xml

%install
install -Dpm755 target/release/interrupteur %{buildroot}%{_bindir}/interrupteur
install -Dpm755 target/release/interrupteur-service %{buildroot}%{_libexecdir}/interrupteur-service
install -Dpm755 target/release/interrupteur-session %{buildroot}%{_libexecdir}/interrupteur-session
install -Dpm644 data/interrupteur.service %{buildroot}%{_unitdir}/interrupteur.service
install -Dpm644 data/80-interrupteur.preset %{buildroot}%{_presetdir}/80-interrupteur.preset
install -Dpm644 data/%{id}.Service.service %{buildroot}%{_datadir}/dbus-1/system-services/%{id}.Service.service
install -Dpm644 data/%{id}.Service.conf %{buildroot}%{_datadir}/dbus-1/system.d/%{id}.Service.conf
install -Dpm644 data/%{id}.policy %{buildroot}%{_datadir}/polkit-1/actions/%{id}.policy
install -Dpm644 data/%{id}.desktop %{buildroot}%{_datadir}/applications/%{id}.desktop
install -Dpm644 data/interrupteur-session.desktop %{buildroot}%{_sysconfdir}/xdg/autostart/interrupteur-session.desktop
install -Dpm644 data/%{id}.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/%{id}.svg
install -Dpm644 data/%{id}.metainfo.xml %{buildroot}%{_metainfodir}/%{id}.metainfo.xml

%post
%systemd_post interrupteur.service

%preun
%systemd_preun interrupteur.service

%postun
%systemd_postun_with_restart interrupteur.service

%files
%license LICENSE
%doc README.md
%{_bindir}/interrupteur
%{_libexecdir}/interrupteur-service
%{_libexecdir}/interrupteur-session
%{_unitdir}/interrupteur.service
%{_presetdir}/80-interrupteur.preset
%{_datadir}/dbus-1/system-services/%{id}.Service.service
%{_datadir}/dbus-1/system.d/%{id}.Service.conf
%{_datadir}/polkit-1/actions/%{id}.policy
%{_datadir}/applications/%{id}.desktop
%config(noreplace) %{_sysconfdir}/xdg/autostart/interrupteur-session.desktop
%{_datadir}/icons/hicolor/scalable/apps/%{id}.svg
%{_metainfodir}/%{id}.metainfo.xml
