//! Fenêtre de réglage d'Interrupteur.

mod fenetre;
mod pont;

use adw::prelude::*;
use gtk::{gdk, glib};
use interrupteur::dbus::APPLICATION;

const STYLE: &str = "
.pastille { border-radius: 999px; min-width: 104px; min-height: 104px; color: white; }
.pastille.ok { background: #26a269; }
.pastille.souci { background: #9a6700; }
.pastille.attente { background: #5e5c64; }
.onglet { padding-left: 14px; padding-right: 14px; }
.machine { font-size: 22pt; font-weight: 800; }
.phrase { font-size: 12.5pt; }
.rond { border-radius: 999px; min-width: 24px; min-height: 24px; color: white; }
.rond.ok { background: #26a269; }
.rond.souci { background: #9a6700; }
.rond.attente { background: #5e5c64; }
";

fn main() -> glib::ExitCode {
    let app = adw::Application::builder().application_id(APPLICATION).build();
    app.connect_startup(|_| {
        let css = gtk::CssProvider::new();
        css.load_from_string(STYLE);
        if let Some(ecran) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &ecran,
                &css,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        gtk::Window::set_default_icon_name(APPLICATION);
        pont::lancer_agent();
    });
    app.connect_activate(|app| match app.active_window() {
        Some(f) => f.present(),
        None => fenetre::ouvrir(app),
    });
    app.run()
}
