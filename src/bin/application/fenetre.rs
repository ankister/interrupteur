use adw::prelude::*;
use gtk::{gio, glib};
use interrupteur::ha::{self, Connexion, Trouve};
use interrupteur::maj::{self, MiseAJour};
use interrupteur::modele::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use crate::pont::{self, faire};

/// Vrai si la carte ne sait pas allumer le PC et qu'il ne reste que des boutons.
fn sans_reveil(e: &Etat) -> bool {
    !e.capable()
}

pub struct Fenetre {
    fenetre: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    vues: gtk::Stack,
    pages: adw::ViewStack,
    bandeau_maj: adw::Banner,
    bandeau_arret: adw::Banner,
    panne: adw::StatusPage,

    // État
    pastille: gtk::Image,
    machine: gtk::Label,
    phrase: gtk::Label,
    duree: gtk::Label,
    v_reveil: Verif,
    v_service: Verif,
    v_ha: Verif,
    groupe_test: adw::PreferencesGroup,
    test: adw::ActionRow,
    bouton_test: gtk::Button,
    groupe_histo: adw::PreferencesGroup,
    histo: gtk::ListBox,

    // Allumage
    filaire: gtk::ToggleButton,
    wifi: gtk::ToggleButton,
    groupe_carte: adw::PreferencesGroup,
    reveil: adw::SwitchRow,
    carte: adw::ComboRow,
    cartes: RefCell<Vec<String>>,
    mac: adw::ActionRow,
    ip: adw::ActionRow,
    capacite: adw::ActionRow,
    groupe_bios: adw::PreferencesGroup,
    bios_wol: gtk::CheckButton,
    bios_erp: gtk::CheckButton,
    groupe_wifi: adw::PreferencesGroup,
    wifi_couper: adw::ActionRow,
    wifi_remettre: adw::ActionRow,
    b_eteindre: adw::SwitchRow,
    b_veille: adw::SwitchRow,
    groupe_cable: adw::PreferencesGroup,

    // Extinction
    groupe_coupure: adw::PreferencesGroup,
    c_eteindre: gtk::CheckButton,
    c_veille: gtk::CheckButton,
    delai: adw::SpinRow,
    attendre: adw::SwitchRow,
    sans_session: adw::SwitchRow,
    b_redemarrer: adw::SwitchRow,
    b_verrouiller: adw::SwitchRow,

    // Home Assistant
    maison: adw::ActionRow,
    maison_etat: gtk::Label,
    acces: adw::ActionRow,
    nom: adw::EntryRow,
    piece: adw::ComboRow,
    pieces: RefCell<Vec<String>>,
    groupe_elements: adw::PreferencesGroup,
    elements: gtk::ListBox,
    elements_affiches: RefCell<String>,

    // Connexion
    trouves: gtk::ListBox,
    liste_trouves: RefCell<Vec<Trouve>>,
    cherche: gtk::Spinner,
    adresse: adw::EntryRow,
    jeton: adw::PasswordEntryRow,
    connecter: gtk::Button,
    retour: gtk::Button,
    attente: gtk::Label,

    etat: RefCell<Option<Etat>>,
    /// La fenêtre se met à jour : ne pas prendre ça pour un clic.
    sourd: Cell<bool>,
    /// Réglages en cours d'envoi : l'état reçu pourrait être l'ancien.
    envois: Cell<u32>,
    /// L'utilisateur a demandé à se reconnecter.
    reconnexion: Cell<bool>,
    occupe: Cell<bool>,
    /// Numéro de la connexion en cours : un nouveau clic remplace l'ancienne.
    tour: Cell<u32>,
    version: RefCell<Option<MiseAJour>>,
}

struct Verif {
    ligne: adw::ActionRow,
    icone: gtk::Image,
    bouton: gtk::Button,
}

#[derive(Clone, Copy, PartialEq)]
enum Ton {
    Ok,
    Souci,
    Attente,
}

impl Ton {
    fn classe(self) -> &'static str {
        match self {
            Ton::Ok => "ok",
            Ton::Souci => "souci",
            Ton::Attente => "attente",
        }
    }
}

fn teinter(w: &impl IsA<gtk::Widget>, ton: Ton) {
    for t in [Ton::Ok, Ton::Souci, Ton::Attente] {
        if t == ton {
            w.add_css_class(t.classe());
        } else {
            w.remove_css_class(t.classe());
        }
    }
}

impl Verif {
    fn nouvelle(titre: &str, bouton: &str) -> Verif {
        let icone = gtk::Image::builder()
            .icon_name("emblem-ok-symbolic")
            .pixel_size(14)
            .css_classes(["rond", "attente"])
            .valign(gtk::Align::Center)
            .build();
        let bouton = gtk::Button::builder()
            .label(bouton)
            .valign(gtk::Align::Center)
            .css_classes(["suggested-action"])
            .visible(false)
            .build();
        let ligne = adw::ActionRow::builder().title(titre).build();
        ligne.add_prefix(&icone);
        ligne.add_suffix(&bouton);
        Verif { ligne, icone, bouton }
    }
    fn montrer(&self, ton: Ton, texte: &str, corriger: bool) {
        teinter(&self.icone, ton);
        self.icone.set_icon_name(Some(match ton {
            Ton::Ok => "emblem-ok-symbolic",
            Ton::Souci => "dialog-warning-symbolic",
            Ton::Attente => "content-loading-symbolic",
        }));
        self.ligne.set_subtitle(&glib::markup_escape_text(texte));
        self.bouton.set_visible(corriger);
    }
}

fn groupe(titre: &str) -> adw::PreferencesGroup {
    adw::PreferencesGroup::builder().title(titre).build()
}

fn info(titre: &str, texte: &str) -> adw::ActionRow {
    adw::ActionRow::builder().title(titre).subtitle(texte).build()
}

/// Ligne entière cliquable (AdwButtonRow demande une version plus récente).
fn ligne_bouton(titre: &str) -> adw::ActionRow {
    let l = adw::ActionRow::builder().title(titre).activatable(true).build();
    l.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    l
}

fn bascule(titre: &str, texte: &str) -> adw::SwitchRow {
    adw::SwitchRow::builder().title(titre).subtitle(texte).build()
}

fn liste() -> gtk::ListBox {
    gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build()
}

fn page(groupes: &[&adw::PreferencesGroup]) -> adw::PreferencesPage {
    let p = adw::PreferencesPage::new();
    for g in groupes {
        p.add(*g);
    }
    p
}

fn duree_lisible(s: u64) -> String {
    let (j, h, m) = (s / 86400, s / 3600 % 24, s / 60 % 60);
    match (j, h, m) {
        (0, 0, 0) => "moins d'une minute".into(),
        (0, 0, m) => format!("{m} min"),
        (0, h, m) => format!("{h} h {m:02}"),
        (1, h, _) => format!("1 jour et {h} h"),
        (j, h, _) => format!("{j} jours et {h} h"),
    }
}

fn date_lisible(t: i64) -> String {
    use chrono::TimeZone;
    let Some(d) = chrono::Local.timestamp_opt(t, 0).single() else { return String::new() };
    let jours = (chrono::Local::now().date_naive() - d.date_naive()).num_days();
    match jours {
        0 => format!("Aujourd'hui {}", d.format("%H:%M")),
        1 => format!("Hier {}", d.format("%H:%M")),
        _ => d.format("%d/%m %H:%M").to_string(),
    }
}

fn mois_lisible(t: i64) -> String {
    use chrono::{Datelike, TimeZone};
    const MOIS: [&str; 12] = [
        "janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre",
        "octobre", "novembre", "décembre",
    ];
    let Some(d) = chrono::Local.timestamp_opt(t, 0).single() else { return String::new() };
    format!("{} {}", MOIS[d.month0() as usize], d.year())
}

pub fn ouvrir(app: &adw::Application) {
    let f = Fenetre::construire(app);
    f.brancher(app);
    f.fenetre.present();
    f.relire();
    f.chercher_version(false);
}

impl Fenetre {
    fn construire(app: &adw::Application) -> Rc<Fenetre> {
        // ------------------------------------------------------------ État
        let pastille = gtk::Image::builder()
            .icon_name("system-shutdown-symbolic")
            .pixel_size(56)
            .css_classes(["pastille", "attente"])
            .valign(gtk::Align::Center)
            .build();
        let texte = |classe: &str| {
            gtk::Label::builder().xalign(0.0).wrap(true).css_classes([classe]).build()
        };
        let (machine, phrase, duree) = (texte("machine"), texte("phrase"), texte("dim-label"));
        let mots = gtk::Box::new(gtk::Orientation::Vertical, 4);
        mots.set_valign(gtk::Align::Center);
        mots.append(&machine);
        mots.append(&phrase);
        mots.append(&duree);
        let tete = gtk::Box::new(gtk::Orientation::Horizontal, 26);
        tete.append(&pastille);
        tete.append(&mots);
        let g_tete = adw::PreferencesGroup::new();
        g_tete.add(&tete);

        let v_reveil = Verif::nouvelle("Allumage par le réseau", "Corriger");
        let v_service = Verif::nouvelle("Extinction à distance", "Corriger");
        let v_ha = Verif::nouvelle("Home Assistant", "Corriger");
        let g_verif = groupe("Vérifications");
        for v in [&v_reveil, &v_service, &v_ha] {
            g_verif.add(&v.ligne);
        }
        let groupe_test = groupe("Essayer en vrai");
        let test = info("Test complet", "");
        let bouton_test = gtk::Button::builder()
            .label("Lancer")
            .valign(gtk::Align::Center)
            .css_classes(["suggested-action"])
            .build();
        test.add_suffix(&bouton_test);
        groupe_test.add(&test);
        let groupe_histo = groupe("Dernières commandes");
        let histo = liste();
        groupe_histo.add(&histo);
        let p_etat = page(&[&g_tete, &g_verif, &groupe_test, &groupe_histo]);

        // -------------------------------------------------------- Allumage
        let filaire = gtk::ToggleButton::with_label("Filaire");
        let wifi = gtk::ToggleButton::with_label("Wi-Fi");
        wifi.set_group(Some(&filaire));
        let choix = gtk::Box::builder().css_classes(["linked"]).homogeneous(true).build();
        choix.append(&filaire);
        choix.append(&wifi);
        let g_liaison = groupe("Connexion du PC");
        g_liaison.add(&choix);

        let groupe_carte = groupe("Allumage par le réseau");
        let reveil = bascule("Autoriser l'allumage à distance", "");
        let carte = adw::ComboRow::builder().title("Carte réseau").build();
        let copier = |ligne: &adw::ActionRow| {
            let b = gtk::Button::builder()
                .icon_name("edit-copy-symbolic")
                .tooltip_text("Copier")
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            ligne.add_suffix(&b);
            let l = ligne.clone();
            b.connect_clicked(move |b| {
                b.clipboard().set_text(&l.subtitle().unwrap_or_default());
            });
        };
        let mac = info("Adresse MAC", "");
        mac.add_css_class("property");
        copier(&mac);
        let ip = info("Adresse IP", "");
        ip.add_css_class("property");
        ip.set_tooltip_text(Some("Si la box change cette adresse, Home Assistant est mis à jour tout seul."));
        copier(&ip);
        let capacite = info("Réveil par le Wi-Fi", "");
        groupe_carte.add(&capacite);
        groupe_carte.add(&reveil);
        groupe_carte.add(&carte);
        groupe_carte.add(&mac);
        groupe_carte.add(&ip);

        let groupe_bios = adw::PreferencesGroup::builder()
            .title("À régler dans le BIOS")
            .description("L'application ne peut pas le faire à ta place. Coche ce qui est fait.")
            .build();
        let coche = |titre: &str, texte: &str| {
            let c = gtk::CheckButton::builder().valign(gtk::Align::Center).build();
            let l = info(titre, texte);
            l.add_prefix(&c);
            l.set_activatable_widget(Some(&c));
            groupe_bios.add(&l);
            c
        };
        let bios_wol = coche("Activer « Wake on LAN »", "Parfois nommé « Power On By PCI-E »");
        let bios_erp = coche(
            "Désactiver « ErP » ou « Deep Sleep »",
            "Sinon la carte réseau n'est plus alimentée une fois le PC éteint",
        );
        let bios = ligne_bouton("Redémarrer dans le BIOS");
        bios.set_action_name(Some("app.bios"));
        groupe_bios.add(&bios);

        let groupe_wifi = groupe("");
        let wifi_couper = info("Le couper met le PC en veille", "");
        let wifi_remettre = info("Le remettre réveille le PC", "Un PC complètement éteint ne peut pas être rallumé par le Wi-Fi");
        let b_eteindre = bascule("Bouton « Éteindre complètement »", "Il faudra rallumer le PC à la main");
        let b_veille = bascule("Bouton « Mettre en veille »", "Il faudra réveiller le PC à la main");
        for l in [&wifi_couper, &wifi_remettre] {
            groupe_wifi.add(l);
        }
        groupe_wifi.add(&b_eteindre);
        groupe_wifi.add(&b_veille);
        let groupe_cable = groupe("Pour l'allumer aussi à distance");
        groupe_cable.add(&info(
            "Relier le PC par câble",
            "À la box ou à une borne Wi-Fi proche, puis choisis « Filaire » en haut de cette page",
        ));
        let p_allumage =
            page(&[&g_liaison, &groupe_carte, &groupe_wifi, &groupe_cable, &groupe_bios]);

        // ------------------------------------------------------ Extinction
        let groupe_coupure = groupe("Quand Home Assistant coupe l'interrupteur");
        let c_eteindre = gtk::CheckButton::builder().valign(gtk::Align::Center).build();
        let c_veille =
            gtk::CheckButton::builder().valign(gtk::Align::Center).group(&c_eteindre).build();
        for (c, t, d) in [
            (&c_eteindre, "Éteindre", "Arrêt complet, comme depuis le menu GNOME"),
            (&c_veille, "Mettre en veille", "Se rallume en quelques secondes, consomme un peu"),
        ] {
            let l = info(t, d);
            l.add_prefix(c);
            l.set_activatable_widget(Some(c));
            groupe_coupure.add(&l);
        }
        let g_prudence = groupe("Éviter les mauvaises surprises");
        let delai = adw::SpinRow::builder()
            .title("Délai pour annuler, en secondes")
            .subtitle("Une notification s'affiche sur le PC avant l'arrêt")
            .adjustment(&gtk::Adjustment::new(30.0, 0.0, 600.0, 5.0, 30.0, 0.0))
            .build();
        let attendre = bascule(
            "Attendre la fin d'une mise à jour",
            "Ne coupe pas le PC pendant que dnf installe des paquets",
        );
        let sans_session = bascule(
            "Fonctionner sans session ouverte",
            "Permet d'éteindre le PC resté sur l'écran de connexion",
        );
        g_prudence.add(&delai);
        g_prudence.add(&attendre);
        g_prudence.add(&sans_session);
        let g_boutons = groupe("Boutons en plus dans Home Assistant");
        let b_redemarrer = bascule("Redémarrer", "");
        let b_verrouiller = bascule("Verrouiller la session", "");
        g_boutons.add(&b_redemarrer);
        g_boutons.add(&b_verrouiller);
        let p_extinction = page(&[&groupe_coupure, &g_prudence, &g_boutons]);

        // -------------------------------------------------- Home Assistant
        let g_connexion = groupe("Connexion");
        let maison = info("Home Assistant", "");
        let maison_etat = gtk::Label::new(None);
        maison.add_suffix(&maison_etat);
        let acces = info("", "Révocable à tout moment depuis ton profil Home Assistant");
        let reconnecter = gtk::Button::builder()
            .label("Se reconnecter")
            .valign(gtk::Align::Center)
            .action_name("app.reconnecter")
            .build();
        acces.add_suffix(&reconnecter);
        g_connexion.add(&maison);
        g_connexion.add(&acces);
        let g_affichage = groupe("Affichage");
        let nom = adw::EntryRow::builder().title("Nom dans Home Assistant").show_apply_button(true).build();
        let piece = adw::ComboRow::builder().title("Pièce").build();
        g_affichage.add(&nom);
        g_affichage.add(&piece);
        let groupe_elements = adw::PreferencesGroup::builder()
            .title("Créé dans Home Assistant")
            .description("L'application s'en occupe seule, sans fichier YAML.")
            .build();
        let elements = liste();
        groupe_elements.add(&elements);
        let g_actions = adw::PreferencesGroup::new();
        let refaire = ligne_bouton("Recréer les éléments");
        refaire.set_action_name(Some("app.recreer"));
        let retirer = ligne_bouton("Tout retirer de Home Assistant");
        retirer.set_action_name(Some("app.delier"));
        retirer.add_css_class("error");
        g_actions.add(&refaire);
        g_actions.add(&retirer);
        let p_ha = page(&[&g_connexion, &g_affichage, &groupe_elements, &g_actions]);

        // ---------------------------------------------- Vue principale
        let pages = adw::ViewStack::new();
        pages.add_titled(&p_etat, Some("etat"), "État");
        pages.add_titled(&p_allumage, Some("allumage"), "Allumage");
        pages.add_titled(&p_extinction, Some("extinction"), "Extinction");
        pages.add_titled(&p_ha, Some("ha"), "Home Assistant");

        // ---------------------------------------------- Premier lancement
        let trouves = liste();
        let cherche = gtk::Spinner::new();
        let g_trouves = groupe("Trouvé sur ton réseau");
        g_trouves.set_header_suffix(Some(&cherche));
        g_trouves.add(&trouves);
        let g_adresse = adw::PreferencesGroup::new();
        let adresse = adw::EntryRow::builder().title("Saisir une autre adresse").build();
        g_adresse.add(&adresse);
        let avance = adw::ExpanderRow::builder().title("Utiliser un jeton d'accès à la place").build();
        let jeton = adw::PasswordEntryRow::builder().title("Jeton longue durée").build();
        avance.add_row(&jeton);
        g_adresse.add(&avance);
        let connecter = gtk::Button::builder()
            .label("Se connecter dans le navigateur")
            .halign(gtk::Align::Center)
            .css_classes(["pill", "suggested-action"])
            .sensitive(false)
            .build();
        let retour = gtk::Button::builder().label("Annuler").halign(gtk::Align::Center).css_classes(["pill"]).build();
        let attente = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).visible(false).build();
        let g_boutons2 = adw::PreferencesGroup::new();
        let col = gtk::Box::new(gtk::Orientation::Vertical, 12);
        col.append(&connecter);
        col.append(&attente);
        col.append(&retour);
        g_boutons2.add(&col);
        let g_savoir = groupe("Bon à savoir");
        for t in [
            "Utilise un compte administrateur de Home Assistant.",
            "La connexion reste valable 10 ans, même si le PC reste éteint longtemps.",
            "Le mot de passe administrateur du PC sera demandé une fois.",
        ] {
            g_savoir.add(&adw::ActionRow::builder().title(t).build());
        }
        let intro = adw::PreferencesGroup::new();
        let titre = gtk::Label::builder().label("Relier ce PC à Home Assistant").wrap(true).justify(gtk::Justification::Center).css_classes(["title-1"]).build();
        let sous = gtk::Label::builder()
            .label("Identifie-toi une seule fois dans ton navigateur. L'application crée ensuite l'interrupteur toute seule.")
            .wrap(true).justify(gtk::Justification::Center).build();
        let col = gtk::Box::new(gtk::Orientation::Vertical, 8);
        col.append(&titre);
        col.append(&sous);
        intro.add(&col);
        let p_connexion = page(&[&intro, &g_trouves, &g_adresse, &g_boutons2, &g_savoir]);

        let panne = adw::StatusPage::builder()
            .icon_name("dialog-warning-symbolic")
            .title("Le service ne répond pas")
            .child(
                &gtk::Button::builder()
                    .label("Démarrer le service")
                    .halign(gtk::Align::Center)
                    .css_classes(["pill", "suggested-action"])
                    .action_name("app.demarrer-service")
                    .build(),
            )
            .build();
        let attente_page = adw::StatusPage::new();

        let vues = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).build();
        vues.add_named(&attente_page, Some("attente"));
        vues.add_named(&pages, Some("principale"));
        vues.add_named(&p_connexion, Some("connexion"));
        vues.add_named(&panne, Some("panne"));

        // ------------------------------------------------------- Fenêtre
        let menu = gio::Menu::new();
        menu.append(Some("Rechercher une mise à jour"), Some("app.maj"));
        menu.append(Some("Vérifier les mises à jour chaque jour"), Some("app.maj-auto"));
        menu.append(Some("À propos d'Interrupteur"), Some("app.a-propos"));
        // Onglets en texte seul ; AdwInlineViewSwitcher demande une version plus récente.
        let onglets = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        onglets.set_valign(gtk::Align::Center);
        let mut premier: Option<gtk::ToggleButton> = None;
        for (cle, titre) in [
            ("etat", "État"),
            ("allumage", "Allumage"),
            ("extinction", "Extinction"),
            ("ha", "Home Assistant"),
        ] {
            let b = gtk::ToggleButton::builder().label(titre).css_classes(["flat", "onglet"]).build();
            b.set_group(premier.as_ref());
            premier.get_or_insert_with(|| b.clone());
            let p = pages.clone();
            b.connect_toggled(move |b| {
                if b.is_active() {
                    p.set_visible_child_name(cle);
                }
            });
            let c = b.clone();
            pages.connect_visible_child_name_notify(move |p| {
                if p.visible_child_name().as_deref() == Some(cle) {
                    c.set_active(true);
                }
            });
            b.set_active(cle == "etat");
            onglets.append(&b);
        }
        let titres = gtk::Stack::new();
        titres.add_named(&onglets, Some("onglets"));
        titres.add_named(&adw::WindowTitle::new("Interrupteur", ""), Some("titre"));
        vues.bind_property("visible-child-name", &titres, "visible-child-name")
            .transform_to(|_, v: Option<String>| {
                Some(if v.as_deref() == Some("principale") { "onglets" } else { "titre" }.to_string())
            })
            .sync_create()
            .build();
        let barre = adw::HeaderBar::builder().title_widget(&titres).build();
        barre.pack_start(
            &gtk::MenuButton::builder()
                .icon_name("open-menu-symbolic")
                .menu_model(&menu)
                .primary(true)
                .tooltip_text("Menu principal")
                .build(),
        );
        let bandeau_maj = adw::Banner::new("");
        let bandeau_arret = adw::Banner::builder().button_label("Annuler").build();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&vues));
        let cadre = adw::ToolbarView::new();
        cadre.add_top_bar(&barre);
        cadre.add_top_bar(&bandeau_arret);
        cadre.add_top_bar(&bandeau_maj);
        cadre.set_content(Some(&toasts));
        let fenetre = adw::ApplicationWindow::builder()
            .application(app)
            .title("Interrupteur")
            .default_width(760)
            .default_height(820)
            .width_request(620)
            .height_request(400)
            .content(&cadre)
            .build();

        Rc::new(Fenetre {
            fenetre, toasts, vues, pages, bandeau_maj, bandeau_arret, panne,
            pastille, machine, phrase, duree, v_reveil, v_service, v_ha,
            groupe_test, test, bouton_test, groupe_histo, histo,
            filaire, wifi, groupe_carte, reveil, carte, cartes: RefCell::default(), mac, ip,
            capacite, groupe_bios, bios_wol, bios_erp, groupe_wifi, wifi_couper, wifi_remettre,
            b_eteindre, b_veille, groupe_cable,
            groupe_coupure, c_eteindre, c_veille, delai, attendre, sans_session, b_redemarrer,
            b_verrouiller,
            maison, maison_etat, acces, nom, piece, pieces: RefCell::default(),
            groupe_elements, elements, elements_affiches: RefCell::default(),
            trouves, liste_trouves: RefCell::default(), cherche, adresse, jeton, connecter,
            retour, attente,
            etat: RefCell::new(None),
            sourd: Cell::new(false),
            envois: Cell::new(0),
            reconnexion: Cell::new(false),
            occupe: Cell::new(false),
            tour: Cell::new(0),
            version: RefCell::new(None),
        })
    }

    fn dire(&self, texte: &str) {
        self.toasts.add_toast(
            adw::Toast::builder().title(glib::markup_escape_text(texte)).timeout(6).build(),
        );
    }

    fn voir(&self, vue: &str) {
        if self.vues.visible_child_name().as_deref() != Some(vue) {
            self.vues.set_visible_child_name(vue);
        }
    }

    // ------------------------------------------------------------- État reçu

    fn relire(self: &Rc<Self>) {
        let s = self.clone();
        faire(pont::etat(), move |r| match r {
            Ok(e) => s.montrer(e),
            Err(t) => {
                s.panne.set_description(Some(&glib::markup_escape_text(&t)));
                s.voir("panne");
            }
        });
    }

    fn montrer(self: &Rc<Self>, e: Etat) {
        if self.envois.get() > 0 {
            return;
        }
        let relie = e.ha.lien != Lien::Aucun;
        if !relie || self.reconnexion.get() {
            if self.vues.visible_child_name().as_deref() != Some("connexion") {
                self.chercher_maisons();
            }
            self.retour.set_visible(relie);
            self.voir("connexion");
        } else {
            self.voir("principale");
        }
        let avant = self.etat.replace(Some(e.clone()));
        let change = |f: fn(&Etat) -> String| avant.as_ref().map(f) != Some(f(&e));
        self.sourd.set(true);
        self.montrer_etat(&e);
        self.montrer_reglages(&e);
        self.montrer_ha(&e);
        if change(|e| format!("{:?}", e.historique)) {
            self.histo.remove_all();
            for ev in e.historique.iter().take(6) {
                let l = adw::ActionRow::builder().title(glib::markup_escape_text(&ev.texte)).build();
                let d = gtk::Label::builder().label(date_lisible(ev.date)).css_classes(["dim-label"]).build();
                l.add_suffix(&d);
                self.histo.append(&l);
            }
        }
        // Comparé à ce qui est affiché : `regler` a déjà mis le nouveau nom dans `etat`.
        let contenu = format!("{:?}{}", e.ha.elements, e.reglages.nom);
        if self.elements_affiches.replace(contenu.clone()) != contenu {
            self.elements.remove_all();
            for el in &e.ha.elements {
                let l = info(
                    &glib::markup_escape_text(&el.role.nom(&e.reglages.nom)),
                    el.role.description(),
                );
                l.set_tooltip_text(Some(&el.entity_id));
                self.elements.append(&l);
            }
        }
        let connecte = |e: &Etat| format!("{}", e.ha.lien == Lien::Connecte);
        if e.ha.lien == Lien::Connecte && change(connecte) {
            self.charger_pieces();
        }
        self.sourd.set(false);
    }

    fn montrer_etat(&self, e: &Etat) {
        let r = &e.reglages;
        let carte = e.carte();
        let capable = e.capable();
        let connecte = e.ha.lien == Lien::Connecte;
        let nom_carte = carte.map(|c| c.nom.clone()).unwrap_or_default();
        let mot = if r.liaison == Liaison::Wifi { "Wi-Fi" } else { "filaire" };

        // Réveil
        let reveil_ok = match carte {
            None => {
                self.v_reveil.montrer(Ton::Souci, &format!("Aucune carte {mot} trouvée sur ce PC"), false);
                false
            }
            Some(c) if !c.capable => {
                let t = format!("La carte {mot} {nom_carte} ne sait pas allumer le PC");
                self.v_reveil.montrer(Ton::Attente, &t, false);
                false
            }
            Some(c) if c.actif => {
                let quoi = if r.liaison == Liaison::Wifi { "Réveil par le Wi-Fi" } else { "Wake-on-LAN" };
                self.v_reveil.montrer(Ton::Ok, &format!("{quoi} actif sur la carte {mot} {nom_carte}"), false);
                true
            }
            Some(_) => {
                let t = format!("Le Wake-on-LAN est désactivé sur la carte {nom_carte}");
                self.v_reveil.montrer(Ton::Souci, &t, true);
                false
            }
        };
        self.v_service.montrer(
            Ton::Ok,
            if r.sans_session {
                "Le service tourne, même sans session ouverte"
            } else {
                "Le service tourne, seulement quand une session est ouverte"
            },
            false,
        );
        // Home Assistant
        let complet = e.ha.manquants.is_empty() && !e.ha.elements.is_empty();
        let ha_ok = connecte && complet;
        let nom = &r.nom;
        match e.ha.lien {
            Lien::Connecte if complet && sans_reveil(e) => {
                self.v_ha.montrer(Ton::Ok, &format!("Connecté, boutons de « {nom} » créés"), false)
            }
            Lien::Connecte if complet => {
                self.v_ha.montrer(Ton::Ok, &format!("Connecté, interrupteur « {nom} » créé"), false)
            }
            Lien::Connecte => {
                let t = e.ha.erreur.clone().unwrap_or("Connecté, mais des éléments manquent dans Home Assistant".into());
                self.v_ha.montrer(Ton::Souci, &t, true)
            }
            Lien::EnCours => self.v_ha.montrer(Ton::Attente, "Connexion en cours", false),
            Lien::Refuse => self.v_ha.montrer(Ton::Souci, "Home Assistant refuse l'accès, reconnecte-toi", true),
            Lien::Injoignable | Lien::Aucun => {
                self.v_ha.montrer(Ton::Souci, "Home Assistant ne répond pas, nouvel essai automatique", false)
            }
        }

        let (ton, phrase) = match (ha_ok, capable, reveil_ok) {
            (true, true, true) => (Ton::Ok, "Prêt. Home Assistant peut l'allumer et l'éteindre."),
            (true, true, false) => (Ton::Souci, "Home Assistant peut l'éteindre, mais pas le rallumer."),
            (true, false, _) => (Ton::Ok, "Home Assistant peut l'éteindre et le redémarrer."),
            (false, ..) if e.ha.lien == Lien::EnCours => (Ton::Attente, "Connexion à Home Assistant…"),
            (false, ..) => (Ton::Souci, "Home Assistant ne peut pas encore commander ce PC."),
        };
        teinter(&self.pastille, ton);
        self.machine.set_label(&e.machine);
        self.phrase.set_label(phrase);
        self.duree.set_label(&format!("Allumé depuis {}", duree_lisible(e.allume_depuis)));

        // Test
        self.groupe_test.set_visible(capable);
        self.bouton_test.set_sensitive(ha_ok && reveil_ok && e.arret.is_none());
        let veille = r.liaison == Liaison::Wifi || r.coupure == Action::Veille;
        let (verbe, retour) = if veille { ("Met en veille", "réveille") } else { ("Éteint", "rallume") };
        let fin_test = e.test.as_ref().filter(|t| t.resultat != Resultat::Annule);
        self.test.set_title(if fin_test.is_some() { "Dernier test complet" } else { "Test complet" });
        self.bouton_test.set_label(if fin_test.is_some() { "Relancer" } else { "Lancer" });
        self.test.set_subtitle(&match fin_test {
            None => format!("{verbe} ce PC, puis Home Assistant le {retour} une minute plus tard. Le résultat s'affiche ici ensuite."),
            Some(t) => {
                let quand = date_lisible(t.date);
                match t.resultat {
                    Resultat::Reussi => format!("Réussi. {quand}, le PC s'est arrêté puis Home Assistant l'a rallumé."),
                    Resultat::PasRallume => "Le PC s'est arrêté, mais ne s'est pas rallumé. Vérifie le BIOS dans la page Allumage.".into(),
                    Resultat::PasDeReveil => "Le PC s'est arrêté, mais Home Assistant n'a pas envoyé le signal d'allumage.".into(),
                    Resultat::EnCours | Resultat::Annule => "Test en cours, le PC va s'arrêter puis se rallumer.".to_string(),
                }
            }
        });
        self.groupe_histo.set_visible(!e.historique.is_empty());

        match &e.arret {
            Some(a) if a.attend_maj => {
                self.bandeau_arret.set_title("Arrêt du PC dès la fin de la mise à jour en cours")
            }
            Some(a) => self.bandeau_arret.set_title(&format!(
                "Ce PC {} dans {} secondes",
                a.action.annonce(),
                a.restant
            )),
            None => {}
        }
        self.bandeau_arret.set_revealed(e.arret.is_some());
    }

    fn montrer_reglages(&self, e: &Etat) {
        let r = &e.reglages;
        let en_wifi = r.liaison == Liaison::Wifi;
        let capable = e.capable();
        if en_wifi { self.wifi.set_active(true) } else { self.filaire.set_active(true) }
        self.groupe_carte.set_title(if en_wifi { "Allumage par le Wi-Fi" } else { "Allumage par le réseau" });
        let du_type: Vec<&Carte> = e.cartes.iter().filter(|c| c.liaison == r.liaison).collect();
        let noms: Vec<String> = du_type.iter().map(|c| c.nom.clone()).collect();
        if *self.cartes.borrow() != noms {
            let l: Vec<&str> = noms.iter().map(String::as_str).collect();
            self.carte.set_model(Some(&gtk::StringList::new(&l)));
            *self.cartes.borrow_mut() = noms.clone();
        }
        let carte = e.carte();
        if let Some(i) = carte.and_then(|c| noms.iter().position(|n| *n == c.nom)) {
            self.carte.set_selected(i as u32);
        }
        self.carte.set_visible(!noms.is_empty());
        self.mac.set_visible(carte.is_some());
        self.ip.set_visible(carte.is_some());
        if let Some(c) = carte {
            self.mac.set_subtitle(&c.mac.to_uppercase());
            self.ip.set_subtitle(c.ip.as_deref().unwrap_or("Non connectée"));
        }
        self.reveil.set_visible(capable);
        self.reveil.set_active(r.reveil);
        self.reveil.set_title(if en_wifi { "Autoriser le réveil à distance" } else { "Autoriser l'allumage à distance" });
        self.reveil.set_subtitle(if en_wifi {
            "Reste actif après chaque redémarrage"
        } else {
            "Active le Wake-on-LAN, et le garde actif après chaque redémarrage"
        });
        self.capacite.set_visible(en_wifi || !capable);
        self.capacite.set_title(if en_wifi { "Réveil par le Wi-Fi" } else { "Allumage par le réseau" });
        self.capacite.set_subtitle(match (carte, capable) {
            (None, _) => "Aucune carte de ce type trouvée sur ce PC",
            (_, true) => "La carte le permet quand le PC est en veille",
            (_, false) => "Cette carte ne le permet pas. Le PC devra être allumé à la main.",
        });
        self.groupe_bios.set_visible(!en_wifi);
        self.bios_wol.set_active(r.bios_wol);
        self.bios_erp.set_active(r.bios_erp);

        self.groupe_wifi.set_visible(en_wifi || !capable);
        self.groupe_wifi.set_title(if capable {
            "Ce que fait l'interrupteur"
        } else {
            "Ce que Home Assistant peut faire"
        });
        let delai = if r.delai == 0 {
            "Tout de suite".to_string()
        } else {
            format!("Après {} secondes, avec la possibilité d'annuler", r.delai)
        };
        self.wifi_couper.set_title(if capable { "Le couper met le PC en veille" } else { "Éteindre et redémarrer" });
        self.wifi_couper.set_subtitle(&delai);
        self.wifi_remettre.set_visible(capable);
        self.b_eteindre.set_visible(capable);
        self.b_eteindre.set_active(r.bouton_eteindre);
        self.b_veille.set_visible(!capable);
        self.b_veille.set_active(r.bouton_veille);
        self.groupe_cable.set_visible(en_wifi && !capable);

        self.groupe_coupure.set_visible(!en_wifi && capable);
        if r.coupure == Action::Veille { &self.c_veille } else { &self.c_eteindre }.set_active(true);
        if self.delai.value() as u32 != r.delai {
            self.delai.set_value(r.delai as f64);
        }
        self.attendre.set_active(r.attendre_maj);
        self.sans_session.set_active(r.sans_session);
        self.b_redemarrer.set_active(r.bouton_redemarrer);
        self.b_verrouiller.set_active(r.bouton_verrouiller);
    }

    fn montrer_ha(&self, e: &Etat) {
        let titre = if e.ha.maison.is_empty() { "Home Assistant" } else { &e.ha.maison };
        self.maison.set_title(&glib::markup_escape_text(titre));
        self.maison.set_subtitle(&glib::markup_escape_text(&e.ha.url));
        let (texte, classe) = match e.ha.lien {
            Lien::Connecte => ("Connecté", "success"),
            Lien::EnCours => ("Connexion…", "dim-label"),
            Lien::Refuse => ("Accès refusé", "warning"),
            Lien::Injoignable | Lien::Aucun => ("Ne répond pas", "warning"),
        };
        self.maison_etat.set_label(texte);
        self.maison_etat.set_css_classes(&[classe]);
        self.acces.set_title(&match e.ha.expire {
            Some(t) => format!("Accès autorisé jusqu'en {}", mois_lisible(t)),
            None => "Accès par un jeton collé à la main".into(),
        });
        if !self.nom.has_focus() && self.nom.text() != e.reglages.nom {
            // Ne pas remplacer un nom en cours de saisie.
            let saisie = self.nom.focus_child().is_some();
            if !saisie {
                self.nom.set_text(&e.reglages.nom);
            }
        }
        self.montrer_piece(&e.reglages.piece);
        self.groupe_elements.set_visible(!e.ha.elements.is_empty());
    }

    fn montrer_piece(&self, piece: &str) {
        let mut l = self.pieces.borrow().clone();
        if !piece.is_empty() && !l.iter().any(|p| p == piece) {
            l.push(piece.into());
        }
        let mut noms = vec!["Aucune"];
        noms.extend(l.iter().map(String::as_str));
        let modele = self.piece.model().and_downcast::<gtk::StringList>();
        let actuel: Vec<String> = modele
            .map(|m| (0..m.n_items()).filter_map(|i| m.string(i)).map(String::from).collect())
            .unwrap_or_default();
        if actuel != noms {
            self.piece.set_model(Some(&gtk::StringList::new(&noms)));
        }
        let i = l.iter().position(|p| p == piece).map_or(0, |i| i + 1);
        self.piece.set_selected(i as u32);
    }

    fn charger_pieces(self: &Rc<Self>) {
        let s = self.clone();
        faire(pont::pieces(), move |r| {
            if let Ok(p) = r {
                *s.pieces.borrow_mut() = p;
                let piece = s.etat.borrow().as_ref().map(|e| e.reglages.piece.clone());
                s.sourd.set(true);
                s.montrer_piece(&piece.unwrap_or_default());
                s.sourd.set(false);
            }
        });
    }

    // --------------------------------------------------------------- Réglages

    /// Applique un changement, l'envoie au service, puis relit l'état réel.
    fn regler(self: &Rc<Self>, change: impl FnOnce(&mut Reglages)) {
        if self.sourd.get() {
            return;
        }
        let r = {
            let mut e = self.etat.borrow_mut();
            let Some(e) = e.as_mut() else { return };
            change(&mut e.reglages);
            e.reglages.clone()
        };
        self.envois.set(self.envois.get() + 1);
        let s = self.clone();
        faire(pont::regler(r), move |r| {
            s.envois.set(s.envois.get() - 1);
            if let Err(t) = r {
                s.dire(&t);
            }
            if s.envois.get() == 0 {
                s.relire();
            }
        });
    }

    fn brancher(self: &Rc<Self>, app: &adw::Application) {
        let s = self.clone();
        pont::surveiller(move || s.relire());
        let s = Rc::downgrade(self);
        glib::timeout_add_seconds_local(10, move || {
            let Some(s) = s.upgrade() else { return glib::ControlFlow::Break };
            if s.fenetre.is_active() || s.vues.visible_child_name().as_deref() != Some("principale") {
                s.relire();
            }
            glib::ControlFlow::Continue
        });

        macro_rules! bascule {
            ($($w:ident => $champ:ident),*) => {$(
                let s = self.clone();
                self.$w.connect_active_notify(move |w| {
                    let v = w.is_active();
                    s.regler(|r| r.$champ = v);
                });
            )*};
        }
        bascule!(
            reveil => reveil, b_eteindre => bouton_eteindre, b_veille => bouton_veille,
            attendre => attendre_maj, sans_session => sans_session,
            b_redemarrer => bouton_redemarrer, b_verrouiller => bouton_verrouiller,
            bios_wol => bios_wol, bios_erp => bios_erp
        );
        let s = self.clone();
        self.wifi.connect_toggled(move |b| {
            let l = if b.is_active() { Liaison::Wifi } else { Liaison::Filaire };
            s.regler(|r| {
                r.liaison = l;
                r.carte = None;
            });
        });
        let s = self.clone();
        self.carte.connect_selected_notify(move |c| {
            let nom = s.cartes.borrow().get(c.selected() as usize).cloned();
            s.regler(|r| r.carte = nom);
        });
        let s = self.clone();
        self.c_veille.connect_toggled(move |c| {
            let a = if c.is_active() { Action::Veille } else { Action::Eteindre };
            s.regler(|r| r.coupure = a);
        });
        // Attend la fin des clics sur + et − avant d'envoyer.
        let (s, attente) = (self.clone(), Rc::new(Cell::new(0u32)));
        self.delai.connect_value_notify(move |_| {
            if s.sourd.get() {
                return;
            }
            attente.set(attente.get() + 1);
            let (s, attente, tour) = (s.clone(), attente.clone(), attente.get());
            glib::timeout_add_local_once(Duration::from_millis(500), move || {
                if attente.get() == tour {
                    let v = s.delai.value() as u32;
                    s.regler(|r| r.delai = v);
                }
            });
        });
        let s = self.clone();
        self.nom.connect_apply(move |n| {
            let v = n.text().to_string();
            s.regler(|r| r.nom = v);
        });
        let s = self.clone();
        self.piece.connect_selected_notify(move |c| {
            let v = match c.selected() {
                0 => String::new(),
                _ => c.selected_item().and_downcast::<gtk::StringObject>().map(|o| o.string().to_string()).unwrap_or_default(),
            };
            s.regler(|r| r.piece = v);
        });

        let s = self.clone();
        self.v_reveil.bouton.connect_clicked(move |_| s.regler(|r| r.reveil = true));
        let s = self.clone();
        self.v_ha.bouton.connect_clicked(move |_| {
            let refuse = s.etat.borrow().as_ref().is_some_and(|e| e.ha.lien == Lien::Refuse);
            if refuse { s.vouloir_reconnecter() } else { s.recreer() }
        });
        let s = self.clone();
        self.bandeau_arret.connect_button_clicked(move |_| s.lancer(pont::annuler(), "Arrêt annulé"));
        let s = self.clone();
        self.bouton_test.connect_clicked(move |_| {
            let t = s.clone();
            s.confirmer(
                "Lancer le test complet ?",
                "Le PC s'arrête dans 10 secondes, puis Home Assistant le rallume environ une minute après. Enregistre ton travail avant.",
                "Lancer le test",
                false,
                move || t.lancer(pont::tester(), ""),
            );
        });

        // Actions du menu et des pages
        let action = |nom: &str, f: Box<dyn Fn()>| {
            let a = gio::SimpleAction::new(nom, None);
            a.connect_activate(move |_, _| f());
            app.add_action(&a);
        };
        let s = self.clone();
        action("recreer", Box::new(move || s.recreer()));
        let s = self.clone();
        action("reconnecter", Box::new(move || s.vouloir_reconnecter()));
        let s = self.clone();
        action("delier", Box::new(move || {
            let t = s.clone();
            s.confirmer(
                "Tout retirer de Home Assistant ?",
                "L'interrupteur, les boutons et l'accès de ce PC seront supprimés. Tes réglages restent sur le PC.",
                "Tout retirer",
                true,
                move || t.lancer(pont::delier(), "Tout a été retiré"),
            );
        }));
        let s = self.clone();
        action("bios", Box::new(move || {
            let t = s.clone();
            s.confirmer(
                "Redémarrer dans le BIOS ?",
                "Le PC redémarre tout de suite. Enregistre ton travail avant.",
                "Redémarrer",
                false,
                move || t.lancer(pont::commande("systemctl", &["reboot", "--firmware-setup"]), ""),
            );
        }));
        let s = self.clone();
        action("demarrer-service", Box::new(move || {
            s.lancer(
                pont::commande("systemctl", &["enable", "--now", "interrupteur.service"]),
                "Service démarré",
            )
        }));
        let s = self.clone();
        action("maj", Box::new(move || s.chercher_version(true)));
        let s = self.clone();
        action("a-propos", Box::new(move || {
            adw::AboutDialog::builder()
                .application_name("Interrupteur")
                .application_icon(interrupteur::dbus::APPLICATION)
                .version(env!("CARGO_PKG_VERSION"))
                .comments("Allumer et éteindre ce PC depuis Home Assistant")
                .website("https://github.com/ankister/interrupteur")
                .issue_url("https://github.com/ankister/interrupteur/issues")
                .license_type(gtk::License::MitX11)
                .build()
                .present(Some(&s.fenetre));
        }));
        let auto = gio::SimpleAction::new_stateful(
            "maj-auto",
            None,
            &maj::Preferences::lire().automatique.to_variant(),
        );
        auto.connect_activate(|a, _| {
            let mut p = maj::Preferences::lire();
            p.automatique = !p.automatique;
            p.ecrire();
            a.set_state(&p.automatique.to_variant());
        });
        app.add_action(&auto);
        let aller = gio::SimpleAction::new("page", Some(glib::VariantTy::STRING));
        let s = self.clone();
        aller.connect_activate(move |_, v| {
            if let Some(p) = v.and_then(|v| v.str()) {
                s.pages.set_visible_child_name(p);
            }
        });
        app.add_action(&aller);
        for (i, p) in ["etat", "allumage", "extinction", "ha"].iter().enumerate() {
            app.set_accels_for_action(&format!("app.page::{p}"), &[&format!("<Alt>{}", i + 1)]);
        }

        // Connexion
        let s = self.clone();
        self.adresse.connect_changed(move |_| s.verifier_saisie());
        let s = self.clone();
        self.jeton.connect_changed(move |_| s.verifier_saisie());
        let s = self.clone();
        self.connecter.connect_clicked(move |_| s.se_connecter());
        let s = self.clone();
        self.retour.connect_clicked(move |_| {
            s.reconnexion.set(false);
            s.relire();
        });
        // Mise à jour
        let s = self.clone();
        self.bandeau_maj.connect_button_clicked(move |_| s.mettre_a_jour());
    }

    /// Lance une opération du service et dit comment elle s'est passée.
    fn lancer(
        self: &Rc<Self>,
        f: impl std::future::Future<Output = pont::Res<()>> + Send + 'static,
        reussite: &'static str,
    ) {
        let s = self.clone();
        faire(f, move |r| {
            match r {
                Ok(()) if reussite.is_empty() => {}
                Ok(()) => s.dire(reussite),
                Err(t) => s.dire(&t),
            }
            s.relire();
        });
    }

    fn recreer(self: &Rc<Self>) {
        self.dire("Création dans Home Assistant…");
        self.lancer(pont::recreer(), "Éléments recréés");
    }

    fn confirmer(&self, titre: &str, texte: &str, oui: &str, danger: bool, f: impl FnOnce() + 'static) {
        let d = adw::AlertDialog::new(Some(titre), Some(texte));
        d.add_responses(&[("non", "Annuler"), ("oui", oui)]);
        d.set_response_appearance(
            "oui",
            if danger { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested },
        );
        d.set_close_response("non");
        d.choose(Some(&self.fenetre), None::<&gio::Cancellable>, move |r| {
            if r == "oui" {
                f();
            }
        });
    }

    // -------------------------------------------------------------- Connexion

    fn vouloir_reconnecter(self: &Rc<Self>) {
        self.reconnexion.set(true);
        self.chercher_maisons();
        self.retour.set_visible(true);
        self.voir("connexion");
    }

    fn chercher_maisons(self: &Rc<Self>) {
        self.trouves.remove_all();
        self.trouves.append(&info("Recherche en cours…", ""));
        self.cherche.set_visible(true);
        self.cherche.start();
        let s = self.clone();
        faire(ha::chercher(Duration::from_secs(4)), move |l| {
            s.cherche.stop();
            s.cherche.set_visible(false);
            s.trouves.remove_all();
            if l.is_empty() {
                s.trouves.append(&info("Aucun Home Assistant trouvé", "Saisis son adresse ci-dessous"));
            }
            let mut premier: Option<gtk::CheckButton> = None;
            for t in &l {
                let c = gtk::CheckButton::builder().valign(gtk::Align::Center).build();
                match &premier {
                    None => {
                        c.set_active(true);
                        premier = Some(c.clone());
                    }
                    Some(p) => c.set_group(Some(p)),
                }
                let ligne = info(&glib::markup_escape_text(&t.nom), &glib::markup_escape_text(&t.url));
                ligne.add_prefix(&c);
                ligne.set_activatable_widget(Some(&c));
                s.trouves.append(&ligne);
            }
            *s.liste_trouves.borrow_mut() = l;
            s.verifier_saisie();
        });
    }

    fn adresse_choisie(&self) -> Option<String> {
        let saisie = self.adresse.text();
        if !saisie.trim().is_empty() {
            return ha::normaliser_url(&saisie);
        }
        let l = self.liste_trouves.borrow();
        (0..l.len())
            .find(|i| {
                self.trouves
                    .row_at_index(*i as i32)
                    .and_downcast::<adw::ActionRow>()
                    .and_then(|r| r.activatable_widget())
                    .and_downcast::<gtk::CheckButton>()
                    .is_some_and(|c| c.is_active())
            })
            .map(|i| l[i].url.clone())
    }

    fn verifier_saisie(&self) {
        let par_jeton = !self.jeton.text().trim().is_empty();
        self.connecter.set_label(if par_jeton {
            "Se connecter avec ce jeton"
        } else {
            "Se connecter dans le navigateur"
        });
        self.connecter.set_sensitive(!self.occupe.get() && self.adresse_choisie().is_some());
    }

    fn occuper(&self, texte: &str) {
        self.occupe.set(!texte.is_empty());
        self.attente.set_label(texte);
        self.attente.set_visible(!texte.is_empty());
        self.verifier_saisie();
    }

    fn se_connecter(self: &Rc<Self>) {
        let Some(url) = self.adresse_choisie() else { return };
        let jeton = self.jeton.text().trim().to_string();
        if !jeton.is_empty() {
            self.finir_connexion(Ok(Acces { url, jeton, nom_jeton: String::new(), expire: None }));
            return;
        }
        self.occuper("Connexion à Home Assistant…");
        let s = self.clone();
        faire(async move { Connexion::preparer(&url).await }, move |r| match r {
            Err(e) => {
                s.occuper("");
                s.dire(&e.to_string());
            }
            Ok(c) => {
                s.occuper("Identifie-toi dans la page qui vient de s'ouvrir dans ton navigateur.\nPage fermée par erreur ? Clique à nouveau sur le bouton.");
                // Page fermée par erreur : le bouton doit pouvoir en rouvrir une.
                s.occupe.set(false);
                s.verifier_saisie();
                let tour = s.tour.get() + 1;
                s.tour.set(tour);
                let t = s.clone();
                gtk::UriLauncher::new(&c.adresse()).launch(
                    Some(&s.fenetre),
                    None::<&gio::Cancellable>,
                    move |r| {
                        if r.is_err() {
                            t.dire("Impossible d'ouvrir le navigateur.");
                            t.occuper("");
                        }
                    },
                );
                let machine = glib::host_name().to_string();
                faire(async move { c.terminer(&machine).await }, move |r| {
                    if s.tour.get() == tour {
                        s.finir_connexion(r.map_err(|e| e.to_string()))
                    }
                });
            }
        });
    }

    fn finir_connexion(self: &Rc<Self>, r: pont::Res<Acces>) {
        let acces = match r {
            Ok(a) => a,
            Err(t) => {
                self.occuper("");
                return self.dire(&t);
            }
        };
        self.fenetre.present();
        self.occuper("Création de l'interrupteur dans Home Assistant…");
        let s = self.clone();
        faire(pont::relier(acces), move |r| {
            s.occuper("");
            match r {
                Ok(()) => {
                    s.jeton.set_text("");
                    s.reconnexion.set(false);
                    s.dire("Ce PC est relié à Home Assistant");
                }
                Err(t) => s.dire(&t),
            }
            s.relire();
        });
    }

    // ------------------------------------------------------------ Mise à jour

    fn chercher_version(self: &Rc<Self>, demande: bool) {
        if !demande && !maj::Preferences::lire().automatique {
            return;
        }
        let s = self.clone();
        faire(maj::chercher(), move |r| match r {
            Ok(Some(m)) => {
                s.bandeau_maj.set_title(&format!("Interrupteur {} est disponible", m.version));
                s.bandeau_maj.set_button_label(Some(if m.rpm.is_some() { "Mettre à jour" } else { "Voir" }));
                s.bandeau_maj.set_revealed(true);
                *s.version.borrow_mut() = Some(m);
            }
            Ok(None) if demande => s.dire(concat!(
                "Tu as la dernière version (",
                env!("CARGO_PKG_VERSION"),
                ")"
            )),
            Err(t) if demande => s.dire(&t),
            _ => {}
        });
    }

    fn mettre_a_jour(self: &Rc<Self>) {
        let Some(m) = self.version.borrow().clone() else {
            // Mise à jour installée : le bouton relance l'application.
            let _ = std::process::Command::new("sh")
                .args(["-c", "sleep 1; exec interrupteur"])
                .spawn();
            self.fenetre.close();
            return;
        };
        let Some(rpm) = m.rpm else {
            // Pas de RPM pour cette Fedora : montre la page des versions.
            gtk::UriLauncher::new(maj::PAGE).launch(
                Some(&self.fenetre),
                None::<&gio::Cancellable>,
                |_| {},
            );
            return;
        };
        self.bandeau_maj.set_title("Téléchargement et installation…");
        self.bandeau_maj.set_button_label(None);
        let s = self.clone();
        let version = m.version.clone();
        faire(
            async move { maj::installer(&maj::telecharger(&rpm).await?).await },
            move |r| match r {
                Ok(()) => {
                    *s.version.borrow_mut() = None;
                    s.bandeau_maj.set_title(&format!("Version {version} installée"));
                    s.bandeau_maj.set_button_label(Some("Relancer"));
                }
                Err(t) => {
                    s.dire(&t);
                    s.bandeau_maj.set_title(&format!("Interrupteur {version} est disponible"));
                    s.bandeau_maj.set_button_label(Some("Mettre à jour"));
                }
            },
        );
    }
}
