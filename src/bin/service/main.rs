//! Service système : reste relié à Home Assistant, même sans session ouverte,
//! et exécute les commandes des boutons.

mod machine;

use futures_util::StreamExt;
use interrupteur::dbus::{CHEMIN, SERVICE};
use interrupteur::ha::{self, Atelier, Erreur, Machine, Ws, EVENEMENT};
use interrupteur::modele::*;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, Notify};
use zbus::message::Header;

const DROIT_REGLER: &str = "io.github.ankister.Interrupteur.regler";
const DROIT_RELIER: &str = "io.github.ankister.Interrupteur.relier";

/// Ce que le service garde d'un démarrage à l'autre.
#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
struct Memoire {
    pc: String,
    elements: Vec<Element>,
    maison: String,
    /// Dernière IP donnée à Home Assistant pour vérifier que le PC répond.
    ip: String,
    /// Adresse MAC du bouton de réveil créé dans Home Assistant.
    mac: String,
    /// Version de l'interrupteur créé dans Home Assistant (voir `ha::PROGRAMME`).
    programme: u32,
    demarrage: String,
    historique: Vec<Evenement>,
    test: Option<Test>,
}

#[derive(Default)]
struct Interne {
    reglages: Reglages,
    acces: Option<Acces>,
    memoire: Memoire,
    cartes: Vec<Carte>,
    lien: Lien,
    manquants: Vec<Role>,
    erreur: Option<String>,
    arret: Option<Arret>,
    /// Qui vient d'annuler : « sur le PC » ou « par Home Assistant ».
    annule_par: &'static str,
    /// Arrêt montré par Home Assistant. Il le reste après la fin du compte à
    /// rebours, le temps que le PC ne réponde plus.
    affiche: Option<Action>,
}

struct Noyau {
    dossier: PathBuf,
    etat: Mutex<Interne>,
    /// Une seule opération à la fois dans Home Assistant.
    chantier: Mutex<()>,
    relancer: Notify,
    annuler: Notify,
    maintenant: Notify,
    publier: Notify,
    bus: zbus::Connection,
}

type Partage = Arc<Noyau>;

fn maintenant() -> i64 {
    chrono::Utc::now().timestamp()
}

fn charger<T: DeserializeOwned + Default>(dossier: &std::path::Path, nom: &str) -> T {
    let Ok(t) = std::fs::read_to_string(dossier.join(nom)) else { return T::default() };
    serde_json::from_str(&t).unwrap_or_else(|e| {
        eprintln!("{nom} illisible, ignoré : {e}");
        T::default()
    })
}

fn ecrire<T: Serialize>(dossier: &std::path::Path, nom: &str, v: &T) {
    let (cible, tmp) = (dossier.join(nom), dossier.join(format!(".{nom}.tmp")));
    let r = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(v)?)?;
        f.sync_all()?;
        std::fs::rename(&tmp, &cible)
    })();
    if let Err(e) = r {
        eprintln!("Impossible d'enregistrer {nom} : {e}");
    }
}

impl Noyau {
    fn sauver_memoire(&self, i: &Interne) {
        ecrire(&self.dossier, "memoire.json", &i.memoire);
    }

    async fn signaler(&self) {
        let _ = self
            .bus
            .emit_signal(None::<&str>, CHEMIN, "io.github.ankister.Interrupteur.Service1", "Change", &())
            .await;
    }

    async fn signaler_arret(&self) {
        let texte = match &self.etat.lock().await.arret {
            Some(a) => serde_json::to_string(a).unwrap_or_default(),
            None => String::new(),
        };
        let _ = self
            .bus
            .emit_signal(None::<&str>, CHEMIN, "io.github.ankister.Interrupteur.Service1", "Arret", &(texte,))
            .await;
        self.signaler().await;
    }

    async fn afficher_arret(&self, action: Option<Action>) {
        self.etat.lock().await.affiche = action;
        self.publier.notify_one();
    }

    /// Annonce un arrêt, sauf si un autre est déjà en cours.
    async fn engager(&self, action: Action, origine: &str, delai: u32) -> bool {
        {
            let mut i = self.etat.lock().await;
            if i.arret.is_some() {
                return false;
            }
            // Oublie un clic resté d'un compte à rebours précédent.
            for n in [&self.annuler, &self.maintenant] {
                tokio::select! { biased; _ = n.notified() => {}, _ = std::future::ready(()) => {} }
            }
            i.arret = Some(Arret { action, origine: origine.into(), restant: delai, attend_maj: false });
        }
        self.afficher_arret(Some(action)).await;
        self.signaler_arret().await;
        true
    }

    /// Interrompt le compte à rebours, s'il y en a un.
    async fn annuler_arret(&self, par: &'static str) {
        let mut i = self.etat.lock().await;
        if i.arret.is_some() {
            i.annule_par = par;
            self.annuler.notify_one();
        }
    }

    async fn noter(&self, texte: String) {
        let mut i = self.etat.lock().await;
        i.memoire.historique.insert(0, Evenement { date: maintenant(), texte });
        i.memoire.historique.truncate(30);
        self.sauver_memoire(&i);
    }

    async fn relire_cartes(&self) {
        let cartes = machine::cartes().await;
        let mut i = self.etat.lock().await;
        // Au démarrage, NetworkManager peut ne pas être prêt.
        if !cartes.is_empty() || i.cartes.is_empty() {
            i.cartes = cartes;
        }
    }

    /// Remet le réveil comme demandé si le système l'a changé.
    async fn entretenir_reveil(&self) -> Result<(), String> {
        self.relire_cartes().await;
        let (voulu, carte) = {
            let i = self.etat.lock().await;
            (i.reglages.reveil, carte_choisie(&i.reglages, &i.cartes).cloned())
        };
        let Some(carte) = carte else { return Ok(()) };
        if carte.capable && carte.actif != voulu {
            machine::regler_reveil(&carte, voulu).await?;
            self.relire_cartes().await;
        }
        Ok(())
    }

    async fn etat_complet(&self) -> Etat {
        let i = self.etat.lock().await;
        Etat {
            version: env!("CARGO_PKG_VERSION").into(),
            machine: machine::nom_machine(),
            allume_depuis: machine::allume_depuis(),
            reglages: i.reglages.clone(),
            cartes: i.cartes.clone(),
            ha: EtatHa {
                lien: i.lien,
                url: i.acces.as_ref().map(|a| a.url.clone()).unwrap_or_default(),
                maison: i.memoire.maison.clone(),
                expire: i.acces.as_ref().and_then(|a| a.expire),
                elements: i.memoire.elements.clone(),
                manquants: i.manquants.clone(),
                erreur: i.erreur.clone(),
            },
            historique: i.memoire.historique.clone(),
            test: i.memoire.test.clone(),
            arret: i.arret.clone(),
        }
    }

    // -------------------------------------------------------- Home Assistant

    /// Aligne Home Assistant sur les réglages.
    async fn synchroniser(&self, tout_refaire: bool) -> Result<(), String> {
        let _seul = self.chantier.lock().await;
        self.relire_cartes().await;
        let (acces, r, carte, mut elements, pc, ancienne_ip, ancienne_mac, programme) = {
            let i = self.etat.lock().await;
            (
                i.acces.clone(),
                i.reglages.clone(),
                carte_choisie(&i.reglages, &i.cartes).cloned(),
                i.memoire.elements.clone(),
                i.memoire.pc.clone(),
                i.memoire.ip.clone(),
                i.memoire.mac.clone(),
                i.memoire.programme,
            )
        };
        let Some(acces) = acces else { return Ok(()) };
        let carte = carte.ok_or("Aucune carte réseau de ce type sur ce PC.")?;
        let ip = carte.ip.clone().ok_or_else(|| {
            format!("La carte {} n'est pas connectée au réseau.", carte.nom)
        })?;
        if carte.mac.is_empty() {
            return Err(format!("L'adresse MAC de la carte {} est introuvable.", carte.nom));
        }
        let voulus = elements_voulus(&r, carte.capable);
        let mut a = Atelier::ouvrir(&acces).await.map_err(|e| e.to_string())?;
        let m = Machine { id: &pc, mac: &carte.mac, ip: &ip };
        let gardes = a.personnalisations(&elements).await.unwrap_or_default();
        let r1 = async {
            if tout_refaire {
                for e in elements.drain(..) {
                    a.supprimer(&e).await?;
                }
            } else if ancienne_ip != ip {
                if let Some(e) = elements.iter().find(|e| e.role == Role::Presence && e.a_nous) {
                    a.changer_ip(e, &ip).await?;
                }
            }
            // L'adresse MAC d'un réveil ne se modifie pas : il faut le refaire,
            // et l'interrupteur qui s'appuie dessus suit.
            if ancienne_mac != carte.mac {
                if let Some(i) = elements.iter().position(|e| e.role == Role::Reveil) {
                    a.supprimer(&elements[i]).await?;
                    elements.remove(i);
                }
            }
            a.synchroniser(&mut elements, &voulus, &r, &m).await?;
            a.remettre(&elements, &gardes).await;
            if programme != ha::PROGRAMME {
                a.reprogrammer(&elements, &pc).await?;
            }
            Ok::<(), Erreur>(())
        }
        .await;
        {
            let mut i = self.etat.lock().await;
            i.manquants = voulus
                .iter()
                .filter(|v| !elements.iter().any(|e| e.role == **v && !e.entity_id.is_empty()))
                .copied()
                .collect();
            i.memoire.elements = elements;
            if r1.is_ok() {
                i.memoire.ip = ip;
                i.memoire.mac = carte.mac.clone();
                i.memoire.programme = ha::PROGRAMME;
            }
            i.erreur = r1.as_ref().err().map(|e| e.to_string());
            self.sauver_memoire(&i);
        }
        self.signaler().await;
        r1.map_err(|e| e.to_string())
    }

    /// Le réveil créé dans Home Assistant vise-t-il une autre adresse MAC ?
    /// C'est le cas après un changement de carte, ou avec la version 1.0.0 qui
    /// la lisait mal.
    async fn mac_a_refaire(&self) -> bool {
        let i = self.etat.lock().await;
        i.memoire.elements.iter().any(|e| e.role == Role::Reveil)
            && carte_choisie(&i.reglages, &i.cartes)
                .is_some_and(|c| c.capable && !c.mac.is_empty() && c.mac != i.memoire.mac)
    }

    /// Les éléments viennent-ils d'une version qui ne savait pas annuler
    /// l'arrêt depuis Home Assistant ?
    async fn programme_a_refaire(&self) -> bool {
        let i = self.etat.lock().await;
        !i.memoire.elements.is_empty() && i.memoire.programme != ha::PROGRAMME
    }

    /// À chaque connexion : état frais dans Home Assistant, IP suivie,
    /// éléments supprimés à la main repérés, démarrage noté.
    async fn a_la_connexion(&self, reprise: bool) -> ha::Res<()> {
        let _seul = self.chantier.lock().await;
        let (acces, elements, r, carte, ancienne_ip) = {
            let i = self.etat.lock().await;
            (
                i.acces.clone(),
                i.memoire.elements.clone(),
                i.reglages.clone(),
                carte_choisie(&i.reglages, &i.cartes).cloned(),
                i.memoire.ip.clone(),
            )
        };
        let Some(acces) = acces else { return Ok(()) };
        let mut a = Atelier::ouvrir(&acces).await?;
        let config = a.ws.commande(json!({"type": "get_config"})).await?;
        let presence = elements.iter().find(|e| e.role == Role::Presence);
        let ip = carte.as_ref().and_then(|c| c.ip.clone()).unwrap_or_default();
        let mut ip_suivie = false;
        if let Some(p) = presence {
            if p.a_nous && !ip.is_empty() && ip != ancienne_ip {
                ip_suivie = a.changer_ip(p, &ip).await.is_ok();
            }
            let _ = a.rafraichir(&p.entity_id).await;
        }
        let etats = a.etats().await?;
        let connu = |id: &str| etats.iter().find(|e| e["entity_id"] == id);
        let dernier_reveil = elements
            .iter()
            .find(|e| e.role == Role::Reveil)
            .and_then(|e| connu(&e.entity_id)?["state"].as_str().map(String::from))
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(&s).ok())
            .map(|d| d.timestamp());

        let mut i = self.etat.lock().await;
        i.memoire.maison = config["location_name"].as_str().unwrap_or("Home Assistant").into();
        if ip_suivie {
            i.memoire.ip = ip;
        }
        if !elements.is_empty() {
            i.manquants = elements_voulus(&r, carte.is_some_and(|c| c.capable))
                .into_iter()
                .filter(|v| {
                    !elements.iter().any(|e| e.role == *v && connu(&e.entity_id).is_some())
                })
                .collect();
        }
        let demarrage = machine::demarrage();
        let neuf = i.memoire.demarrage != demarrage;
        if neuf || reprise {
            let premier = i.memoire.demarrage.is_empty();
            i.memoire.demarrage = demarrage;
            let allume = if neuf {
                maintenant() - machine::allume_depuis() as i64
            } else {
                maintenant()
            };
            // Le PC démarre dans les secondes qui suivent le paquet de réveil.
            let par_ha = dernier_reveil.is_some_and(|d| (d - 10..d + 180).contains(&allume));
            conclure_test(&mut i.memoire.test, par_ha, allume, dernier_reveil);
            if !premier {
                let verbe = if neuf { "Allumé" } else { "Réveillé" };
                let qui = if par_ha { "par Home Assistant" } else { "à la main" };
                i.memoire
                    .historique
                    .insert(0, Evenement { date: allume, texte: format!("{verbe} {qui}") });
                i.memoire.historique.truncate(30);
            }
        }
        self.sauver_memoire(&i);
        Ok(())
    }

    async fn lien(&self, lien: Lien, erreur: Option<String>) {
        {
            let mut i = self.etat.lock().await;
            if i.lien == lien && i.erreur == erreur {
                return;
            }
            i.lien = lien;
            i.erreur = erreur;
        }
        self.signaler().await;
    }
}

/// Le PC vient de se rallumer : le test en cours a-t-il réussi ?
fn conclure_test(test: &mut Option<Test>, par_ha: bool, allume: i64, reveil: Option<i64>) {
    let Some(t) = test.as_mut().filter(|t| t.resultat == Resultat::EnCours) else { return };
    // Redémarré avant même que le test ait pu éteindre le PC.
    if allume < t.date {
        return;
    }
    t.resultat = if par_ha {
        Resultat::Reussi
    } else if reveil.is_some_and(|r| r >= t.date) {
        Resultat::PasRallume
    } else {
        Resultat::PasDeReveil
    };
}

/// Montre l'arrêt en cours dans Home Assistant, un envoi à la fois.
async fn publier_arrets(n: Partage) {
    loop {
        n.publier.notified().await;
        for _ in 0..3 {
            let (acces, pc, nom, affiche) = {
                let i = n.etat.lock().await;
                (i.acces.clone(), i.memoire.pc.clone(), i.reglages.nom.clone(), i.affiche)
            };
            let Some(acces) = acces else { break };
            match ha::publier_arret(&acces, &pc, &nom, affiche).await {
                Ok(()) => break,
                // Une reconnexion publiera de toute façon l'état du moment.
                Err(e) => eprintln!("{e}"),
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
}

/// Garde la connexion ouverte et la rétablit toute seule.
async fn suivre(n: Partage, mut reprises: tokio::sync::mpsc::Receiver<()>) {
    let mut essais = 0u32;
    let mut reprise = false;
    loop {
        let acces = n.etat.lock().await.acces.clone();
        let Some(acces) = acces else {
            n.lien(Lien::Aucun, None).await;
            n.relancer.notified().await;
            continue;
        };
        if essais == 0 {
            n.lien(Lien::EnCours, None).await;
        }
        let fin = tokio::select! {
            r = ecouter(&n, &acces, &mut essais, &mut reprise) => r,
            _ = n.relancer.notified() => { essais = 0; continue }
            _ = reprises.recv() => { essais = 0; reprise = true; continue }
        };
        let attente = match fin {
            Err(Erreur::Refuse) => {
                n.lien(Lien::Refuse, Some(Erreur::Refuse.to_string())).await;
                300
            }
            Err(e) => {
                // Une coupure de quelques secondes ne mérite pas une alerte.
                if essais >= 2 {
                    n.lien(Lien::Injoignable, Some(e.to_string())).await;
                }
                [2, 3, 5, 10, 20][(essais as usize).min(4)]
            }
            Ok(()) => 2,
        };
        essais += 1;
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(attente)) => {}
            _ = n.relancer.notified() => essais = 0,
            _ = reprises.recv() => { essais = 0; reprise = true }
        }
    }
}

async fn ecouter(
    n: &Partage,
    acces: &Acces,
    essais: &mut u32,
    reprise: &mut bool,
) -> ha::Res<()> {
    let mut ws = Ws::ouvrir(&acces.url, &acces.jeton).await?;
    ws.commande(json!({"type": "subscribe_events", "event_type": EVENEMENT})).await?;
    *essais = 0;
    n.lien(Lien::Connecte, None).await;
    // Efface l'arrêt affiché avant un redémarrage ou une veille.
    let en_cours = n.etat.lock().await.arret.as_ref().map(|a| a.action);
    n.afficher_arret(en_cours).await;
    if n.mac_a_refaire().await || n.programme_a_refaire().await {
        if let Err(e) = n.synchroniser(false).await {
            eprintln!("Mise à jour des éléments : {e}");
        }
    }
    match n.a_la_connexion(*reprise).await {
        Ok(()) => *reprise = false,
        Err(e) => eprintln!("Vérification de Home Assistant : {e}"),
    }
    n.signaler().await;
    let pc = n.etat.lock().await.memoire.pc.clone();
    loop {
        match tokio::time::timeout(Duration::from_secs(25), ws.evenement()).await {
            Ok(e) => {
                let d = e?["event"]["data"].clone();
                if d["pc"] == pc.as_str() {
                    let action = d["action"].as_str().unwrap_or_default().to_string();
                    // Dans l'ordre : une annulation ne doit pas doubler l'arrêt.
                    commander(n.clone(), action).await;
                }
            }
            Err(_) => {
                // Rien reçu : la connexion est-elle encore vivante ?
                let id = ws.lancer(json!({"type": "ping"})).await?;
                if ws.reponse(id, Duration::from_secs(10)).await?.is_none() {
                    return Ok(());
                }
            }
        }
    }
}

// ------------------------------------------------------------------ Commandes

async fn commander(n: Partage, commande: String) {
    match commande.as_str() {
        "annuler" => return n.annuler_arret("par Home Assistant").await,
        // L'interrupteur remis : le PC reste allumé, mais un redémarrage continue.
        "rallumer" => {
            let action = n.etat.lock().await.arret.as_ref().map(|a| a.action);
            if action.is_some_and(|a| a != Action::Redemarrer) {
                n.annuler_arret("par Home Assistant").await;
            }
            return;
        }
        _ => {}
    }
    let r = {
        n.etat.lock().await.reglages.clone()
    };
    let capable = n.etat_complet().await.capable();
    let action = match commande.as_str() {
        "couper" if r.liaison == Liaison::Wifi && capable => Action::Veille,
        "couper" => r.coupure,
        "eteindre" => Action::Eteindre,
        "redemarrer" => Action::Redemarrer,
        "veille" => Action::Veille,
        "verrouiller" => Action::Verrouiller,
        autre => return eprintln!("Commande inconnue : {autre}"),
    };
    if action == Action::Verrouiller {
        if machine::executer(action).await.is_ok() {
            n.noter("Session verrouillée par Home Assistant".into()).await;
            n.signaler().await;
        }
        return;
    }
    if !r.sans_session && !machine::session_ouverte().await {
        n.noter("Commande ignorée, aucune session ouverte".into()).await;
        n.signaler().await;
        return;
    }
    let origine = "Home Assistant";
    if n.engager(action, origine, r.delai).await {
        tokio::spawn(arreter(n, action, origine, r.delai));
    }
}

/// Compte à rebours déjà annoncé par `engager`, puis arrêt. Rend la main à la fin ou à l'annulation.
async fn arreter(n: Partage, action: Action, origine: &str, delai: u32) {
    let mut annule = false;
    for restant in (0..delai).rev() {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(1)) => {
                if let Some(a) = n.etat.lock().await.arret.as_mut() { a.restant = restant; }
            }
            _ = n.maintenant.notified() => break,
            _ = n.annuler.notified() => { annule = true; break }
        }
    }
    let attendre = n.etat.lock().await.reglages.attendre_maj;
    if !annule && attendre && machine::installation_en_cours() {
        if let Some(a) = n.etat.lock().await.arret.as_mut() {
            a.restant = 0;
            a.attend_maj = true;
        }
        n.signaler_arret().await;
        while !annule && machine::installation_en_cours() {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(3)) => {}
                _ = n.annuler.notified() => annule = true,
            }
        }
    }
    let test = origine != "Home Assistant";
    if annule {
        n.afficher_arret(None).await;
        let par = n.etat.lock().await.annule_par;
        n.noter(if test { "Test complet annulé".into() } else { format!("Arrêt annulé {par}") }).await;
        if test {
            let mut i = n.etat.lock().await;
            if let Some(t) = i.memoire.test.as_mut() {
                t.resultat = Resultat::Annule;
            }
            n.sauver_memoire(&i);
        }
    } else {
        n.noter(format!("{} par {origine}", action.fait())).await;
        if let Err(e) = machine::executer(action).await {
            n.noter(e).await;
            n.afficher_arret(None).await;
        } else {
            // Toujours là bien après : l'arrêt n'a pas eu lieu.
            let n = n.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(90)).await;
                if n.etat.lock().await.arret.is_none() {
                    n.afficher_arret(None).await;
                }
            });
        }
    }
    n.etat.lock().await.arret = None;
    n.signaler_arret().await;
}

/// Demande à Home Assistant de rallumer le PC une minute après son extinction.
async fn tester(n: Partage) -> Result<(), String> {
    let etat = n.etat_complet().await;
    if etat.ha.lien != Lien::Connecte {
        return Err("Home Assistant n'est pas connecté.".into());
    }
    let trouve = |role: Role| {
        etat.ha.elements.iter().find(|e| e.role == role).map(|e| e.entity_id.clone())
    };
    let (Some(reveil), Some(presence)) = (trouve(Role::Reveil), trouve(Role::Presence)) else {
        return Err("Le test demande une carte capable d'allumer le PC.".into());
    };
    if etat.arret.is_some() {
        return Err("Un arrêt est déjà en cours.".into());
    }
    let acces = n.etat.lock().await.acces.clone().ok_or("Aucun Home Assistant.")?;
    let mut ws = Ws::ouvrir(&acces.url, &acces.jeton).await.map_err(|e| e.to_string())?;
    let appui = json!({"action": "button.press", "target": {"entity_id": reveil}});
    let id = ws
        .lancer(json!({"type": "execute_script", "sequence": [
            {"wait_template": format!("{{{{ is_state('{presence}', 'off') }}}}"),
             "timeout": {"minutes": 10}, "continue_on_timeout": false},
            {"delay": {"seconds": 60}},
            {"repeat": {"count": 3, "sequence": [appui, {"delay": {"seconds": 5}}]}},
        ]}))
        .await
        .map_err(|e| e.to_string())?;
    // Une réponse immédiate ne peut être qu'un refus.
    if let Err(e) = ws.reponse(id, Duration::from_secs(2)).await {
        return Err(e.to_string());
    }
    let r = &etat.reglages;
    let veille = r.liaison == Liaison::Wifi || r.coupure == Action::Veille;
    {
        let mut i = n.etat.lock().await;
        i.memoire.test = Some(Test { date: maintenant(), veille, resultat: Resultat::EnCours });
        n.sauver_memoire(&i);
    }
    let action = if veille { Action::Veille } else { Action::Eteindre };
    tokio::spawn(async move {
        let origine = "le test complet";
        if n.engager(action, origine, 10).await {
            arreter(n, action, origine, 10).await;
        }
        // Garde la connexion ouverte jusqu'à l'arrêt du PC.
        drop(ws);
    });
    Ok(())
}

// ---------------------------------------------------------------------- D-Bus

struct Interface(Partage);

fn echec(e: impl Into<String>) -> zbus::fdo::Error {
    zbus::fdo::Error::Failed(e.into())
}

/// polkit décide si l'appelant a le droit, en demandant le mot de passe s'il faut.
async fn autoriser(n: &Noyau, h: &Header<'_>, droit: &str) -> zbus::fdo::Result<()> {
    let appelant = h.sender().ok_or_else(|| echec("Appel anonyme."))?.to_string();
    let sujet = (
        "system-bus-name",
        HashMap::from([("name", zbus::Variant::from(appelant))]),
    );
    let rien: HashMap<&str, &str> = HashMap::new();
    let r = n
        .bus
        .call_method(
            Some("org.freedesktop.PolicyKit1"),
            "/org/freedesktop/PolicyKit1/Authority",
            Some("org.freedesktop.PolicyKit1.Authority"),
            "CheckAuthorization",
            &(sujet, droit, rien, 1u32, ""),
        )
        .await
        .map_err(|e| echec(format!("Autorisation impossible à vérifier : {e}")))?;
    let (oui, _, _): (bool, bool, HashMap<String, String>) = r.body().deserialize()?;
    if oui { Ok(()) } else { Err(zbus::fdo::Error::AccessDenied("Autorisation refusée.".into())) }
}

fn json_etat(v: &impl Serialize) -> zbus::fdo::Result<String> {
    serde_json::to_string(v).map_err(|e| echec(e.to_string()))
}

#[zbus::interface(name = "io.github.ankister.Interrupteur.Service1")]
impl Interface {
    async fn etat(&self) -> zbus::fdo::Result<String> {
        self.0.relire_cartes().await;
        json_etat(&self.0.etat_complet().await)
    }

    async fn regler(&self, reglages: &str, #[zbus(header)] h: Header<'_>) -> zbus::fdo::Result<()> {
        autoriser(&self.0, &h, DROIT_REGLER).await?;
        let nouveaux: Reglages =
            serde_json::from_str(reglages).map_err(|_| echec("Réglages illisibles."))?;
        let nouveaux = nouveaux.assainir();
        let (avant, elements) = {
            let mut i = self.0.etat.lock().await;
            let avant = std::mem::replace(&mut i.reglages, nouveaux.clone());
            ecrire(&self.0.dossier, "reglages.json", &i.reglages);
            (avant, !i.memoire.elements.is_empty())
        };
        self.0.entretenir_reveil().await.map_err(echec)?;
        // Seuls ces réglages changent quelque chose dans Home Assistant.
        let cle = |r: &Reglages| {
            (
                (r.nom.clone(), r.piece.clone(), r.liaison, r.carte.clone()),
                (r.bouton_eteindre, r.bouton_redemarrer, r.bouton_veille, r.bouton_verrouiller),
            )
        };
        let mut fin = Ok(());
        if elements && cle(&avant) != cle(&nouveaux) {
            // Un autre réveil : l'interrupteur doit être refait.
            let autre_carte = (avant.liaison, &avant.carte) != (nouveaux.liaison, &nouveaux.carte);
            fin = self.0.synchroniser(autre_carte).await.map_err(echec);
        }
        self.0.signaler().await;
        fin
    }

    async fn relier(&self, acces: &str, #[zbus(header)] h: Header<'_>) -> zbus::fdo::Result<()> {
        autoriser(&self.0, &h, DROIT_RELIER).await?;
        let mut acces: Acces = serde_json::from_str(acces).map_err(|_| echec("Accès illisible."))?;
        acces.url = ha::normaliser_url(&acces.url).ok_or_else(|| echec("Adresse incorrecte."))?;
        let mut ws = Ws::ouvrir(&acces.url, &acces.jeton).await.map_err(|e| echec(e.to_string()))?;
        ha::verifier_admin(&mut ws).await.map_err(|e| echec(e.to_string()))?;
        let ancien = {
            let mut i = self.0.etat.lock().await;
            let ancien = i.acces.replace(acces.clone());
            if ancien.as_ref().is_some_and(|a| a.url != acces.url) {
                i.memoire.elements.clear();
            }
            ecrire(&self.0.dossier, "acces.json", &i.acces);
            self.0.sauver_memoire(&i);
            ancien
        };
        if let Some(a) = ancien.filter(|a| a.url == acces.url && a.nom_jeton != acces.nom_jeton) {
            let _ = ha::revoquer(&mut ws, &a.nom_jeton).await;
        }
        let _ = self.0.entretenir_reveil().await;
        let r = self.0.synchroniser(false).await;
        self.0.relancer.notify_one();
        r.map_err(echec)
    }

    async fn recreer(&self, #[zbus(header)] h: Header<'_>) -> zbus::fdo::Result<()> {
        autoriser(&self.0, &h, DROIT_REGLER).await?;
        self.0.synchroniser(true).await.map_err(echec)
    }

    /// Retire tout de Home Assistant, puis oublie l'accès.
    async fn delier(&self, #[zbus(header)] h: Header<'_>) -> zbus::fdo::Result<()> {
        autoriser(&self.0, &h, DROIT_RELIER).await?;
        let _seul = self.0.chantier.lock().await;
        let (acces, elements, pc) = {
            let i = self.0.etat.lock().await;
            (i.acces.clone(), i.memoire.elements.clone(), i.memoire.pc.clone())
        };
        if let Some(acces) = acces {
            match Atelier::ouvrir(&acces).await {
                Ok(mut a) => {
                    // L'interrupteur avant ce dont il dépend.
                    for e in elements.iter().rev() {
                        a.supprimer(e).await.map_err(|e| echec(e.to_string()))?;
                    }
                    let _ = ha::oublier_arret(&acces, &pc).await;
                    let _ = ha::revoquer(&mut a.ws, &acces.nom_jeton).await;
                }
                // Jeton déjà révoqué : il ne reste qu'à oublier l'accès ici.
                Err(Erreur::Refuse) => {}
                Err(e) => return Err(echec(e.to_string())),
            }
        }
        {
            let mut i = self.0.etat.lock().await;
            i.acces = None;
            i.memoire.elements.clear();
            i.memoire.ip.clear();
            i.memoire.mac.clear();
            i.memoire.maison.clear();
            i.memoire.test = None;
            i.manquants.clear();
            i.erreur = None;
            i.lien = Lien::Aucun;
            let _ = std::fs::remove_file(self.0.dossier.join("acces.json"));
            self.0.sauver_memoire(&i);
        }
        self.0.relancer.notify_one();
        self.0.signaler().await;
        Ok(())
    }

    async fn pieces(&self) -> zbus::fdo::Result<Vec<String>> {
        let Some(acces) = self.0.etat.lock().await.acces.clone() else { return Ok(vec![]) };
        let mut a = Atelier::ouvrir(&acces).await.map_err(|e| echec(e.to_string()))?;
        let mut v: Vec<String> =
            a.pieces().await.map_err(|e| echec(e.to_string()))?.into_iter().map(|p| p.1).collect();
        v.sort();
        Ok(v)
    }

    async fn tester(&self, #[zbus(header)] h: Header<'_>) -> zbus::fdo::Result<()> {
        autoriser(&self.0, &h, DROIT_REGLER).await?;
        tester(self.0.clone()).await.map_err(echec)
    }

    async fn annuler(&self, #[zbus(header)] h: Header<'_>) -> zbus::fdo::Result<()> {
        autoriser(&self.0, &h, DROIT_REGLER).await?;
        self.0.annuler_arret("sur le PC").await;
        Ok(())
    }

    async fn maintenant(&self, #[zbus(header)] h: Header<'_>) -> zbus::fdo::Result<()> {
        autoriser(&self.0, &h, DROIT_REGLER).await?;
        self.0.maintenant.notify_one();
        Ok(())
    }

    #[zbus(signal)]
    async fn change(e: &zbus::object_server::SignalEmitter<'_>) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn arret(e: &zbus::object_server::SignalEmitter<'_>, arret: &str) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Logind {
    #[zbus(signal)]
    fn prepare_for_sleep(&self, debut: bool) -> zbus::Result<()>;
}

/// Prévient à chaque sortie de veille : l'ancienne connexion est morte.
async fn surveiller_veille(bus: zbus::Connection, envoi: tokio::sync::mpsc::Sender<()>) {
    let Ok(p) = LogindProxy::new(&bus).await else { return };
    let Ok(mut s) = p.receive_prepare_for_sleep().await else { return };
    while let Some(e) = s.next().await {
        if e.args().is_ok_and(|a| !a.debut) {
            let _ = envoi.send(()).await;
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dossier = PathBuf::from(
        std::env::var("STATE_DIRECTORY").unwrap_or_else(|_| "/var/lib/interrupteur".into()),
    );
    std::fs::create_dir_all(&dossier)?;
    let mut memoire: Memoire = charger(&dossier, "memoire.json");
    if memoire.pc.is_empty() {
        let mut o = [0u8; 8];
        getrandom::fill(&mut o)?;
        memoire.pc = o.iter().map(|b| format!("{b:02x}")).collect();
    }
    let bus = zbus::Connection::system().await?;
    let n: Partage = Arc::new(Noyau {
        etat: Mutex::new(Interne {
            reglages: charger::<Reglages>(&dossier, "reglages.json").assainir(),
            acces: charger(&dossier, "acces.json"),
            memoire,
            ..Default::default()
        }),
        dossier,
        chantier: Mutex::new(()),
        relancer: Notify::new(),
        annuler: Notify::new(),
        maintenant: Notify::new(),
        publier: Notify::new(),
        bus: bus.clone(),
    });
    n.sauver_memoire(&*n.etat.lock().await);
    bus.object_server().at(CHEMIN, Interface(n.clone())).await?;
    bus.request_name(SERVICE).await?;

    let (envoi, reprises) = tokio::sync::mpsc::channel(4);
    tokio::spawn(surveiller_veille(bus, envoi));
    let entretien = n.clone();
    let premier = Arc::new(Notify::new());
    let pret = premier.clone();
    tokio::spawn(async move {
        loop {
            if let Err(e) = entretien.entretenir_reveil().await {
                eprintln!("{e}");
            }
            pret.notify_one();
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
    premier.notified().await;
    tokio::spawn(publier_arrets(n.clone()));
    tokio::spawn(suivre(n.clone(), reprises));

    let mut fin = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! { _ = fin.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_a(date: i64) -> Option<Test> {
        Some(Test { date, veille: false, resultat: Resultat::EnCours })
    }

    #[test]
    fn resultat_du_test() {
        let mut t = test_a(1000);
        conclure_test(&mut t, true, 1130, Some(1125));
        assert_eq!(t.unwrap().resultat, Resultat::Reussi);
        let mut t = test_a(1000);
        conclure_test(&mut t, false, 9000, Some(1125));
        assert_eq!(t.unwrap().resultat, Resultat::PasRallume);
        let mut t = test_a(1000);
        conclure_test(&mut t, false, 9000, Some(500));
        assert_eq!(t.unwrap().resultat, Resultat::PasDeReveil);
    }
}
