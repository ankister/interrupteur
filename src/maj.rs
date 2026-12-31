//! Mise à jour depuis les versions publiées sur GitHub.

use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::Duration;

pub const PAGE: &str = "https://github.com/ankister/interrupteur/releases";
const API: &str = "https://api.github.com/repos/ankister/interrupteur/releases/latest";

#[derive(Deserialize)]
struct Publication {
    tag_name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    assets: Vec<Fichier>,
}

#[derive(Deserialize)]
struct Fichier {
    name: String,
    browser_download_url: String,
    /// « sha256:… », calculé par GitHub.
    digest: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MiseAJour {
    pub version: String,
    pub notes: String,
    /// RPM prévu pour cette Fedora, s'il est publié.
    pub rpm: Option<Rpm>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rpm {
    pub nom: String,
    pub url: String,
    pub sha256: String,
}

fn numeros(v: &str) -> Vec<u32> {
    v.trim_start_matches('v').split('.').map(|n| n.parse().unwrap_or(0)).collect()
}

/// Numéro de la Fedora en cours, d'après /etc/os-release.
fn fedora() -> Option<String> {
    let t = std::fs::read_to_string("/etc/os-release").ok()?;
    let lire = |cle: &str| {
        t.lines().find_map(|l| l.strip_prefix(cle)).map(|v| v.trim_matches('"').to_string())
    };
    if lire("ID=")? != "fedora" {
        return None;
    }
    lire("VERSION_ID=")
}

fn choisir(p: Publication, actuelle: &str, fedora: Option<&str>) -> Option<MiseAJour> {
    if numeros(&p.tag_name) <= numeros(actuelle) {
        return None;
    }
    let fin = format!(".fc{}.{}.rpm", fedora.unwrap_or("?"), std::env::consts::ARCH);
    let rpm = p.assets.into_iter().find(|f| {
        f.name.starts_with("interrupteur-")
            && f.name.ends_with(&fin)
            && !f.name.contains("debug")
            && !f.name.contains('/')
    });
    let rpm = rpm.and_then(|f| {
        let sha256 = f.digest?.strip_prefix("sha256:")?.to_lowercase();
        Some(Rpm { nom: f.name, url: f.browser_download_url, sha256 })
    });
    Some(MiseAJour {
        version: p.tag_name.trim_start_matches('v').into(),
        notes: p.body.trim().into(),
        rpm,
    })
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(concat!("interrupteur/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(180))
        .https_only(true)
        .build()
        .map_err(|e| e.to_string())
}

/// `None` si la version installée est la dernière publiée.
pub async fn chercher() -> Result<Option<MiseAJour>, String> {
    let r = client()?.get(API).send().await.map_err(|_| "GitHub ne répond pas.".to_string())?;
    match r.status().as_u16() {
        200 => {}
        404 => return Ok(None), // aucune version publiée
        403 | 429 => return Err("GitHub demande de réessayer plus tard.".into()),
        s => return Err(format!("GitHub a répondu une erreur ({s}).")),
    }
    let p: Publication =
        r.json().await.map_err(|_| "Réponse illisible de GitHub.".to_string())?;
    Ok(choisir(p, env!("CARGO_PKG_VERSION"), fedora().as_deref()))
}

/// Télécharge le RPM et vérifie son empreinte.
pub async fn telecharger(rpm: &Rpm) -> Result<PathBuf, String> {
    let rate = |_| "Le téléchargement a échoué.".to_string();
    let r = client()?
        .get(&rpm.url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(rate)?;
    let donnees = r.bytes().await.map_err(rate)?;
    let empreinte: String =
        Sha256::digest(&donnees).iter().map(|o| format!("{o:02x}")).collect();
    if empreinte != rpm.sha256 {
        return Err("Le fichier téléchargé est abîmé, il n'a pas été installé.".into());
    }
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")))
        .ok_or("Dossier personnel introuvable.")?
        .join("interrupteur");
    std::fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
    let chemin = cache.join(&rpm.nom);
    std::fs::write(&chemin, &donnees).map_err(|e| e.to_string())?;
    Ok(chemin)
}

/// Installe avec dnf ; le système demande le mot de passe administrateur.
pub async fn installer(chemin: &std::path::Path) -> Result<(), String> {
    let s = tokio::process::Command::new("pkexec")
        .args(["/usr/bin/dnf", "install", "-y"])
        .arg(chemin)
        .output()
        .await
        .map_err(|e| format!("Impossible de lancer l'installation ({e})."))?;
    let _ = std::fs::remove_file(chemin);
    match s.status.code() {
        Some(0) => Ok(()),
        Some(126) | Some(127) => Err("Installation annulée.".into()),
        _ => {
            let t = String::from_utf8_lossy(&s.stderr);
            let l = t.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("erreur inconnue");
            Err(format!("dnf n'a pas pu installer la mise à jour : {}", l.trim()))
        }
    }
}

/// Choix personnels sur les mises à jour, dans ~/.config/interrupteur.
#[derive(Deserialize, serde::Serialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Preferences {
    pub automatique: bool,
    /// Dernière version déjà annoncée par une notification.
    pub annoncee: String,
}

impl Default for Preferences {
    fn default() -> Self {
        Preferences { automatique: true, annoncee: String::new() }
    }
}

impl Preferences {
    fn fichier() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?;
        Some(base.join("interrupteur/maj.json"))
    }
    pub fn lire() -> Self {
        Self::fichier()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }
    pub fn ecrire(&self) {
        let Some(f) = Self::fichier() else { return };
        if let Some(d) = f.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(f, serde_json::to_vec_pretty(self).unwrap_or_default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn publication(tag: &str) -> Publication {
        let f = |n: &str| Fichier {
            name: n.into(),
            browser_download_url: format!("https://x/{n}"),
            digest: Some("sha256:AB".into()),
        };
        Publication {
            tag_name: tag.into(),
            body: "Notes".into(),
            assets: vec![
                f(&format!("interrupteur-1.10.0-1.fc44.{}.rpm", std::env::consts::ARCH)),
                f(&format!("interrupteur-1.10.0-1.fc45.{}.rpm", std::env::consts::ARCH)),
            ],
        }
    }

    #[test]
    fn versions() {
        assert!(choisir(publication("v1.0.0"), "1.0.0", Some("45")).is_none());
        assert!(choisir(publication("v0.9.9"), "1.0.0", Some("45")).is_none());
        let m = choisir(publication("v1.10.0"), "1.9.0", Some("45")).unwrap();
        assert_eq!(m.version, "1.10.0");
        assert!(m.rpm.as_ref().unwrap().nom.contains(".fc45."));
        assert_eq!(m.rpm.unwrap().sha256, "ab");
        // Pas encore de RPM pour cette Fedora : on l'annonce sans l'installer.
        assert!(choisir(publication("v1.10.0"), "1.9.0", Some("46")).unwrap().rpm.is_none());
    }
}
