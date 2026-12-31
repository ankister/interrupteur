//! Réglages et état échangés entre le service et l'application.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Liaison {
    #[default]
    Filaire,
    Wifi,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Eteindre,
    Redemarrer,
    Veille,
    Verrouiller,
}

impl Action {
    /// « Ce PC … dans 30 secondes »
    pub fn annonce(self) -> &'static str {
        match self {
            Action::Eteindre => "s'éteint",
            Action::Redemarrer => "redémarre",
            Action::Veille => "se met en veille",
            Action::Verrouiller => "se verrouille",
        }
    }
    pub fn fait(self) -> &'static str {
        match self {
            Action::Eteindre => "Éteint",
            Action::Redemarrer => "Redémarré",
            Action::Veille => "Mis en veille",
            Action::Verrouiller => "Verrouillé",
        }
    }
    pub fn immediat(self) -> &'static str {
        match self {
            Action::Eteindre => "Éteindre maintenant",
            Action::Redemarrer => "Redémarrer maintenant",
            Action::Veille => "Mettre en veille maintenant",
            Action::Verrouiller => "Verrouiller maintenant",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Reglages {
    pub liaison: Liaison,
    /// Carte choisie ; à défaut, la première du type voulu.
    pub carte: Option<String>,
    pub reveil: bool,
    /// Ce que fait l'interrupteur quand on le coupe (liaison filaire).
    pub coupure: Action,
    pub delai: u32,
    pub attendre_maj: bool,
    pub sans_session: bool,
    pub bouton_redemarrer: bool,
    pub bouton_verrouiller: bool,
    pub bouton_veille: bool,
    pub bouton_eteindre: bool,
    pub nom: String,
    pub piece: String,
    pub bios_wol: bool,
    pub bios_erp: bool,
}

impl Default for Reglages {
    fn default() -> Self {
        Reglages {
            liaison: Liaison::Filaire,
            carte: None,
            reveil: true,
            coupure: Action::Eteindre,
            delai: 30,
            attendre_maj: true,
            sans_session: true,
            bouton_redemarrer: true,
            bouton_verrouiller: false,
            bouton_veille: false,
            bouton_eteindre: true,
            nom: "PC fixe".into(),
            piece: String::new(),
            bios_wol: false,
            bios_erp: false,
        }
    }
}

impl Reglages {
    /// Remet dans les limites ce qui vient de l'extérieur.
    pub fn assainir(mut self) -> Self {
        self.delai = self.delai.clamp(0, 600);
        self.nom = self.nom.trim().chars().take(60).collect();
        if self.nom.is_empty() {
            self.nom = "PC fixe".into();
        }
        self.piece = self.piece.trim().chars().take(60).collect();
        if !matches!(self.coupure, Action::Eteindre | Action::Veille) {
            self.coupure = Action::Eteindre;
        }
        self
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Carte {
    pub nom: String,
    pub liaison: Liaison,
    pub mac: String,
    pub ip: Option<String>,
    /// La carte sait réveiller le PC.
    pub capable: bool,
    /// Le réveil est activé en ce moment.
    pub actif: bool,
}

/// Rôle d'un élément créé dans Home Assistant.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Reveil,
    Presence,
    Interrupteur,
    Eteindre,
    Redemarrer,
    Veille,
    Verrouiller,
    Annuler,
}

impl Role {
    pub fn suffixe(self) -> &'static str {
        match self {
            Role::Interrupteur => "",
            Role::Reveil => "réveil",
            Role::Presence => "présence",
            Role::Eteindre => "éteindre",
            Role::Redemarrer => "redémarrer",
            Role::Veille => "mettre en veille",
            Role::Verrouiller => "verrouiller",
            Role::Annuler => "annuler l'arrêt",
        }
    }
    pub fn nom(self, base: &str) -> String {
        match self.suffixe() {
            "" => base.to_string(),
            s => format!("{base}, {s}"),
        }
    }
    pub fn description(self) -> &'static str {
        match self {
            Role::Interrupteur => "L'interrupteur à mettre sur ton tableau de bord",
            Role::Reveil => "Le bouton Wake-on-LAN que l'interrupteur utilise pour allumer",
            Role::Presence => "Dit à Home Assistant si le PC est allumé",
            Role::Eteindre => "Bouton qui éteint complètement le PC",
            Role::Redemarrer => "Bouton qui redémarre le PC",
            Role::Veille => "Bouton qui met le PC en veille",
            Role::Verrouiller => "Bouton qui verrouille la session",
            Role::Annuler => "Bouton qui interrompt le compte à rebours avant l'arrêt",
        }
    }
    /// Commande envoyée au PC par ce bouton.
    pub fn commande(self) -> Option<&'static str> {
        match self {
            Role::Interrupteur => Some("couper"),
            Role::Eteindre => Some("eteindre"),
            Role::Redemarrer => Some("redemarrer"),
            Role::Veille => Some("veille"),
            Role::Verrouiller => Some("verrouiller"),
            Role::Annuler => Some("annuler"),
            Role::Reveil | Role::Presence => None,
        }
    }
}

/// Ce qui doit exister dans Home Assistant pour ces réglages.
pub fn elements_voulus(r: &Reglages, capable: bool) -> Vec<Role> {
    let mut v = vec![Role::Presence];
    if capable {
        v.push(Role::Reveil);
        v.push(Role::Interrupteur);
        if r.liaison == Liaison::Wifi && r.bouton_eteindre {
            v.push(Role::Eteindre);
        }
    } else {
        v.push(Role::Eteindre);
        if r.bouton_veille {
            v.push(Role::Veille);
        }
    }
    if r.bouton_redemarrer {
        v.push(Role::Redemarrer);
    }
    if r.bouton_verrouiller {
        v.push(Role::Verrouiller);
    }
    v.push(Role::Annuler);
    v
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Element {
    pub role: Role,
    pub entry_id: String,
    pub entity_id: String,
    /// Faux si l'élément existait avant l'application : il ne sera pas supprimé.
    #[serde(default = "vrai")]
    pub a_nous: bool,
}

fn vrai() -> bool {
    true
}

/// Ce que l'application transmet au service après la connexion.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Acces {
    pub url: String,
    pub jeton: String,
    /// Nom du jeton dans Home Assistant, vide s'il a été collé à la main.
    #[serde(default)]
    pub nom_jeton: String,
    /// Fin de validité, en secondes Unix.
    #[serde(default)]
    pub expire: Option<i64>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Lien {
    /// Aucun Home Assistant enregistré.
    #[default]
    Aucun,
    EnCours,
    Connecte,
    Injoignable,
    Refuse,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct EtatHa {
    pub lien: Lien,
    pub url: String,
    pub maison: String,
    pub expire: Option<i64>,
    pub elements: Vec<Element>,
    /// Rôles attendus mais absents de Home Assistant.
    pub manquants: Vec<Role>,
    pub erreur: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Evenement {
    pub date: i64,
    pub texte: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Resultat {
    EnCours,
    Reussi,
    PasRallume,
    PasDeReveil,
    Annule,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Test {
    pub date: i64,
    pub veille: bool,
    pub resultat: Resultat,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Arret {
    pub action: Action,
    /// « Home Assistant » ou « le test complet »
    pub origine: String,
    pub restant: u32,
    /// Le délai est écoulé, on attend la fin d'une mise à jour.
    pub attend_maj: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Etat {
    pub version: String,
    pub machine: String,
    pub allume_depuis: u64,
    pub reglages: Reglages,
    pub cartes: Vec<Carte>,
    pub ha: EtatHa,
    pub historique: Vec<Evenement>,
    pub test: Option<Test>,
    pub arret: Option<Arret>,
}

/// Carte retenue par les réglages.
pub fn carte_choisie<'a>(r: &Reglages, cartes: &'a [Carte]) -> Option<&'a Carte> {
    let du_type = || cartes.iter().filter(|c| c.liaison == r.liaison);
    du_type()
        .find(|c| Some(&c.nom) == r.carte.as_ref())
        .or_else(|| du_type().find(|c| c.ip.is_some()))
        .or_else(|| du_type().next())
}

impl Etat {
    pub fn carte(&self) -> Option<&Carte> {
        carte_choisie(&self.reglages, &self.cartes)
    }
    pub fn capable(&self) -> bool {
        self.carte().is_some_and(|c| c.capable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn carte(nom: &str, liaison: Liaison, ip: bool) -> Carte {
        Carte {
            nom: nom.into(),
            liaison,
            mac: "a8:a1:59:4c:7e:20".into(),
            ip: ip.then(|| "192.168.1.42".into()),
            capable: true,
            actif: true,
        }
    }

    #[test]
    fn choix_de_la_carte() {
        let cartes = [
            carte("wlp2s0", Liaison::Wifi, true),
            carte("enp3s0", Liaison::Filaire, false),
            carte("enp4s0", Liaison::Filaire, true),
        ];
        let mut r = Reglages::default();
        assert_eq!(carte_choisie(&r, &cartes).unwrap().nom, "enp4s0");
        r.carte = Some("enp3s0".into());
        assert_eq!(carte_choisie(&r, &cartes).unwrap().nom, "enp3s0");
        r.liaison = Liaison::Wifi;
        assert_eq!(carte_choisie(&r, &cartes).unwrap().nom, "wlp2s0");
    }

    #[test]
    fn elements_selon_la_carte() {
        let mut r = Reglages::default();
        assert!(elements_voulus(&r, true).contains(&Role::Interrupteur));
        assert!(!elements_voulus(&r, true).contains(&Role::Eteindre));
        r.liaison = Liaison::Wifi;
        assert!(elements_voulus(&r, true).contains(&Role::Eteindre));
        let sans = elements_voulus(&r, false);
        assert!(!sans.contains(&Role::Interrupteur) && !sans.contains(&Role::Reveil));
        assert!(sans.contains(&Role::Eteindre) && sans.contains(&Role::Redemarrer));
        assert!(sans.contains(&Role::Annuler));
    }

    #[test]
    fn reglages_incomplets_ou_absurdes() {
        let r: Reglages = serde_json::from_str(r#"{"delai": 99999, "nom": "  "}"#).unwrap();
        let r = r.assainir();
        assert_eq!((r.delai, r.nom.as_str()), (600, "PC fixe"));
        assert!(r.attendre_maj);
    }
}
