//! Ce PC : cartes réseau, réveil à distance, arrêt, sessions.

use interrupteur::modele::{Action, Carte, Liaison};
use std::os::fd::AsRawFd;
use tokio::process::Command;

/// Lance une commande et rend sa sortie, ou `None` si elle échoue.
async fn sortie(programme: &str, args: &[&str]) -> Option<String> {
    let s = Command::new(programme).args(args).env("LC_ALL", "C").output().await.ok()?;
    s.status.success().then(|| String::from_utf8_lossy(&s.stdout).into_owned())
}

/// Champs d'une ligne `nmcli -t`, où « : » s'écrit « \: ».
fn champs(ligne: &str) -> Vec<String> {
    let mut v = vec![String::new()];
    let mut car = ligne.chars();
    while let Some(c) = car.next() {
        match c {
            '\\' => v.last_mut().unwrap().extend(car.next()),
            ':' => v.push(String::new()),
            c => v.last_mut().unwrap().push(c),
        }
    }
    v
}

/// Valeur d'une ligne « CLÉ:valeur » de `nmcli device show`. Ici nmcli écrit
/// « 10:7c:61:… » sans protéger les « : » : seul le premier sépare.
fn valeur(details: &str, cle: &str) -> Option<String> {
    let (_, v) = details.lines().find(|l| l.starts_with(cle))?.split_once(':')?;
    Some(v.replace("\\:", ":"))
}

/// Six octets non nuls, en minuscules.
fn mac_valide(m: &str) -> Option<String> {
    let m = m.trim().to_lowercase();
    let octets: Vec<&str> = m.split(':').collect();
    let bons = octets.len() == 6
        && octets.iter().all(|o| o.len() == 2 && o.bytes().all(|c| c.is_ascii_hexdigit()))
        && octets.iter().any(|o| *o != "00");
    bons.then_some(m)
}

/// (capable, actif) d'après `ethtool`.
fn lire_ethtool(texte: &str) -> (bool, bool) {
    let valeur = |cle: &str| {
        texte.lines().find_map(|l| l.trim().strip_prefix(cle)).unwrap_or("").trim().to_string()
    };
    (valeur("Supports Wake-on:").contains('g'), valeur("Wake-on:").contains('g'))
}

/// La carte Wi-Fi sait se réveiller sur un « paquet magique » d'après `iw phy`.
fn lire_wowlan(texte: &str) -> bool {
    let mut lignes = texte.lines().skip_while(|l| !l.contains("WoWLAN support"));
    let Some(tete) = lignes.next() else { return false };
    let marge = |l: &str| l.len() - l.trim_start().len();
    lignes
        .take_while(|l| marge(l) > marge(tete) || l.trim_start().starts_with('*'))
        .any(|l| l.contains("wake up on magic packet"))
}

async fn phy(carte: &str) -> Option<String> {
    let c = format!("/sys/class/net/{carte}/phy80211/name");
    Some(tokio::fs::read_to_string(c).await.ok()?.trim().to_string())
}

async fn reveil(nom: &str, liaison: Liaison) -> (bool, bool) {
    match liaison {
        Liaison::Filaire => sortie("ethtool", &[nom]).await.map_or((false, false), |t| lire_ethtool(&t)),
        Liaison::Wifi => {
            let Some(phy) = phy(nom).await else { return (false, false) };
            let capable = sortie("iw", &["phy", &phy, "info"]).await.is_some_and(|t| lire_wowlan(&t));
            let actif = capable
                && sortie("iw", &["phy", &phy, "wowlan", "show"])
                    .await
                    .is_some_and(|t| t.contains("magic packet"));
            (capable, actif)
        }
    }
}

pub async fn cartes() -> Vec<Carte> {
    let mut v = Vec::new();
    let Some(liste) = sortie("nmcli", &["-t", "-f", "DEVICE,TYPE", "device"]).await else {
        return v;
    };
    for ligne in liste.lines() {
        let c = champs(ligne);
        let liaison = match c.get(1).map(String::as_str) {
            Some("ethernet") => Liaison::Filaire,
            Some("wifi") => Liaison::Wifi,
            _ => continue,
        };
        let nom = c[0].clone();
        let details = sortie(
            "nmcli",
            &["-t", "-f", "GENERAL.HWADDR,IP4.ADDRESS", "device", "show", &nom],
        )
        .await
        .unwrap_or_default();
        let lire = |cle: &str| valeur(&details, cle);
        // L'adresse utilisée en ce moment : en Wi-Fi, c'est elle que la box connaît
        // et que la carte surveille en veille, même si elle est aléatoire.
        let mac = tokio::fs::read_to_string(format!("/sys/class/net/{nom}/address"))
            .await
            .ok()
            .and_then(|m| mac_valide(&m))
            .or_else(|| mac_valide(&lire("GENERAL.HWADDR")?))
            .unwrap_or_default();
        let ip = lire("IP4.ADDRESS").and_then(|a| a.split('/').next().map(String::from));
        let (capable, actif) = reveil(&nom, liaison).await;
        v.push(Carte { nom, liaison, mac, ip, capable, actif });
    }
    v
}

/// Active ou coupe le réveil, tout de suite et pour les prochains démarrages.
pub async fn regler_reveil(carte: &Carte, actif: bool) -> Result<(), String> {
    // NetworkManager le réapplique à chaque connexion de la carte.
    let uuid = sortie("nmcli", &["-t", "-f", "UUID,DEVICE", "connection", "show", "--active"])
        .await
        .and_then(|t| {
            t.lines().map(champs).find(|c| c.get(1) == Some(&carte.nom)).map(|c| c[0].clone())
        });
    if let Some(uuid) = &uuid {
        let (cle, valeur) = match (carte.liaison, actif) {
            (Liaison::Filaire, true) => ("802-3-ethernet.wake-on-lan", "magic"),
            (Liaison::Filaire, false) => ("802-3-ethernet.wake-on-lan", "ignore"),
            (Liaison::Wifi, true) => ("802-11-wireless.wake-on-wlan", "magic"),
            (Liaison::Wifi, false) => ("802-11-wireless.wake-on-wlan", "ignore"),
        };
        if sortie("nmcli", &["connection", "modify", "uuid", uuid, cle, valeur]).await.is_none() {
            eprintln!("NetworkManager n'a pas enregistré le réglage de {}", carte.nom);
        }
    }
    let fait = match carte.liaison {
        Liaison::Filaire => {
            sortie("ethtool", &["-s", &carte.nom, "wol", if actif { "g" } else { "d" }]).await
        }
        Liaison::Wifi => {
            let phy = phy(&carte.nom).await.ok_or("Carte Wi-Fi introuvable.")?;
            if actif {
                // Certains pilotes laissent la carte sans droit de réveiller le PC.
                let droit = format!("/sys/class/net/{}/device/power/wakeup", carte.nom);
                let _ = tokio::fs::write(droit, "enabled").await;
                sortie("iw", &["phy", &phy, "wowlan", "enable", "magic-packet"]).await
            } else {
                sortie("iw", &["phy", &phy, "wowlan", "disable"]).await
            }
        }
    };
    match fait {
        Some(_) => Ok(()),
        None => Err(format!("La carte {} refuse ce réglage.", carte.nom)),
    }
}

pub async fn executer(action: Action) -> Result<(), String> {
    // --check-inhibitors=no : le délai d'annulation est déjà passé, et une
    // application ouverte ne doit pas bloquer un arrêt demandé à distance.
    let ok = match action {
        Action::Eteindre => sortie("systemctl", &["poweroff", "--check-inhibitors=no"]).await,
        Action::Redemarrer => sortie("systemctl", &["reboot", "--check-inhibitors=no"]).await,
        Action::Veille => sortie("systemctl", &["suspend", "--check-inhibitors=no"]).await,
        Action::Verrouiller => sortie("loginctl", &["lock-sessions"]).await,
    };
    ok.map(|_| ()).ok_or_else(|| "Le système a refusé la commande.".into())
}

/// Une session d'utilisateur est ouverte (l'écran de connexion ne compte pas).
pub async fn session_ouverte() -> bool {
    let Some(liste) = sortie("loginctl", &["list-sessions", "--no-legend"]).await else {
        return false;
    };
    for ligne in liste.lines() {
        let Some(id) = ligne.split_whitespace().next() else { continue };
        let classe = sortie("loginctl", &["show-session", id, "-p", "Class", "--value"]).await;
        if classe.is_some_and(|c| c.trim() == "user") {
            return true;
        }
    }
    false
}

/// dnf, PackageKit ou GNOME Logiciels est en train d'installer des paquets :
/// rpm garde alors un verrou en écriture sur ce fichier.
pub fn installation_en_cours() -> bool {
    ["/usr/lib/sysimage/rpm/.rpm.lock", "/var/lib/rpm/.rpm.lock"].iter().any(|c| verrouille(c))
}

fn verrouille(chemin: &str) -> bool {
    let Ok(f) = std::fs::File::open(chemin) else { return false };
    let mut v: libc::flock = unsafe { std::mem::zeroed() };
    v.l_type = libc::F_RDLCK as _;
    v.l_whence = libc::SEEK_SET as _;
    let r = unsafe { libc::fcntl(f.as_raw_fd(), libc::F_GETLK, &mut v) };
    r == 0 && v.l_type != libc::F_UNLCK as libc::c_short
}

pub fn nom_machine() -> String {
    let nom = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let nom = nom.trim().split('.').next().unwrap_or("").to_string();
    if nom.is_empty() { "Ce PC".into() } else { nom }
}

pub fn allume_depuis() -> u64 {
    std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|t| t.split('.').next()?.parse().ok())
        .unwrap_or(0)
}

pub fn demarrage() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default().trim().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ethtool() {
        assert_eq!(lire_ethtool("\tSupports Wake-on: pumbg\n\tWake-on: g\n"), (true, true));
        assert_eq!(lire_ethtool("\tSupports Wake-on: pumbg\n\tWake-on: d\n"), (true, false));
        assert_eq!(lire_ethtool("\tLink detected: yes\n"), (false, false));
    }

    #[test]
    fn wowlan() {
        let oui = "\tWoWLAN support:\n\t\t * wake up on disconnect\n\t\t * wake up on magic packet\n\tsoftware interface modes:\n";
        let non = "\tWoWLAN support:\n\t\t * wake up on disconnect\n\tautre:\n\t\t * wake up on magic packet\n";
        assert!(lire_wowlan(oui));
        assert!(!lire_wowlan(non));
        assert!(!lire_wowlan("Wiphy phy0\n"));
    }

    #[test]
    fn adresse_mac() {
        // Sorties réelles, avec ou sans protection des « : ».
        for t in ["GENERAL.HWADDR:10:7C:61:00:00:01", r"GENERAL.HWADDR:10\:7C\:61\:00\:00\:01"] {
            let v = valeur(t, "GENERAL.HWADDR").unwrap();
            assert_eq!(mac_valide(&v).as_deref(), Some("10:7c:61:00:00:01"));
        }
        assert_eq!(
            valeur("IP4.ADDRESS[1]:192.168.1.42/24", "IP4.ADDRESS").as_deref(),
            Some("192.168.1.42/24")
        );
        assert_eq!(mac_valide("10"), None);
        assert_eq!(mac_valide("00:00:00:00:00:00"), None);
    }

    #[test]
    fn nmcli() {
        assert_eq!(champs(r"GENERAL.HWADDR:A8\:A1\:59"), ["GENERAL.HWADDR", "A8:A1:59"]);
    }
}
