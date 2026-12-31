//! Agent de session : prévient avant l'arrêt du PC, avec un bouton pour
//! annuler, et annonce les mises à jour.

use futures_util::StreamExt;
use interrupteur::dbus::{ServiceProxy, APPLICATION, SESSION};
use interrupteur::maj;
use interrupteur::modele::{Arret, Etat};
use std::collections::HashMap;
use std::time::Duration;
use zbus::Variant;

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app: &str,
        remplace: u32,
        icone: &str,
        titre: &str,
        texte: &str,
        actions: &[&str],
        options: HashMap<&str, Variant<'_>>,
        duree: i32,
    ) -> zbus::Result<u32>;
    fn close_notification(&self, id: u32) -> zbus::Result<()>;
    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action: String) -> zbus::Result<()>;
}

fn secondes(n: u32) -> String {
    match n {
        0 | 1 => format!("{n} seconde"),
        n if n % 60 == 0 => format!("{} minute{}", n / 60, if n >= 120 { "s" } else { "" }),
        n => format!("{n} secondes"),
    }
}

async fn montrer(notif: &NotificationsProxy<'_>, id: u32, a: &Arret) -> u32 {
    let (titre, texte) = if a.attend_maj {
        (
            format!("Ce PC {} après la mise à jour", a.action.annonce()),
            "Des paquets sont en cours d'installation.".to_string(),
        )
    } else {
        let par = if a.origine == "Home Assistant" { "Home Assistant" } else { "le test complet" };
        (
            format!("Ce PC {} dans {}", a.action.annonce(), secondes(a.restant)),
            format!("Demandé par {par}. Enregistre ton travail."),
        )
    };
    let mut actions = vec!["annuler", "Annuler"];
    if !a.attend_maj {
        actions.extend(["maintenant", a.action.immediat()]);
    }
    let options = HashMap::from([
        ("urgency", Variant::from(2u8)),
        ("desktop-entry", Variant::from(APPLICATION)),
    ]);
    notif
        .notify("Interrupteur", id, APPLICATION, &titre, &texte, &actions, options, 0)
        .await
        .unwrap_or(id)
}

async fn suivre_arrets(session: zbus::Connection) -> zbus::Result<()> {
    let systeme = zbus::Connection::system().await?;
    let service = ServiceProxy::new(&systeme).await?;
    let notif = NotificationsProxy::new(&session).await?;
    let mut arrets = service.receive_arret().await?;
    let mut clics = notif.receive_action_invoked().await?;
    let mut en_cours: Option<Arret> = None;
    let mut id = 0u32;
    if let Ok(e) = service.etat().await {
        en_cours = serde_json::from_str::<Etat>(&e).ok().and_then(|e| e.arret);
    }
    if let Some(a) = &en_cours {
        id = montrer(&notif, id, a).await;
    }
    let mut tic = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            Some(s) = arrets.next() => {
                let Ok(args) = s.args() else { continue };
                en_cours = serde_json::from_str(args.arret).ok();
                match &en_cours {
                    Some(a) => { id = montrer(&notif, id, a).await; tic.reset(); }
                    None if id != 0 => { let _ = notif.close_notification(id).await; id = 0; }
                    None => {}
                }
            }
            Some(c) = clics.next() => {
                let Ok(args) = c.args() else { continue };
                if id == 0 || args.id != id { continue }
                let r = match args.action.as_str() {
                    "annuler" => service.annuler().await,
                    "maintenant" => service.maintenant().await,
                    _ => continue,
                };
                if let Err(e) = r { eprintln!("{e}"); }
            }
            _ = tic.tick(), if en_cours.as_ref().is_some_and(|a| a.restant > 0) => {
                let a = en_cours.as_mut().unwrap();
                a.restant -= 1;
                // Pas à chaque seconde, pour ne pas faire clignoter la bulle.
                if a.restant > 0 && (a.restant.is_multiple_of(5) || a.restant < 5) {
                    id = montrer(&notif, id, a).await;
                }
            }
        }
    }
}

async fn annoncer_versions(session: zbus::Connection) -> zbus::Result<()> {
    let notif = NotificationsProxy::new(&session).await?;
    let mut clics = notif.receive_action_invoked().await?;
    let mut id = 0u32;
    // Laisse l'ouverture de session se terminer.
    let mut quand = tokio::time::Instant::now() + Duration::from_secs(120);
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(quand) => {
                quand = tokio::time::Instant::now() + Duration::from_secs(24 * 3600);
                let mut p = maj::Preferences::lire();
                if !p.automatique { continue }
                let Ok(Some(m)) = maj::chercher().await else { continue };
                if p.annoncee == m.version { continue }
                let options = HashMap::from([("desktop-entry", Variant::from(APPLICATION))]);
                if let Ok(n) = notif.notify(
                    "Interrupteur", id, APPLICATION,
                    &format!("Interrupteur {} est disponible", m.version),
                    "Ouvre l'application pour l'installer.",
                    &["default", "Ouvrir"], options, -1,
                ).await {
                    id = n;
                    p.annoncee = m.version;
                    p.ecrire();
                }
            }
            Some(c) = clics.next() => {
                if id != 0 && c.args().is_ok_and(|a| a.id == id) {
                    if let Ok(mut enfant) = tokio::process::Command::new("interrupteur").spawn() {
                        tokio::spawn(async move { let _ = enfant.wait().await; });
                    }
                }
            }
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let Ok(session) = zbus::Connection::session().await else { return };
    // Un seul agent par session.
    let seul = session
        .request_name_with_flags(SESSION, zbus::fdo::RequestNameFlags::DO_NOT_QUEUE)
        .await;
    if seul.is_err() {
        return;
    }
    tokio::spawn(annoncer_versions(session.clone()));
    loop {
        if let Err(e) = suivre_arrets(session.clone()).await {
            eprintln!("{e}");
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
        if session.is_closed() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn durees() {
        assert_eq!(super::secondes(30), "30 secondes");
        assert_eq!(super::secondes(1), "1 seconde");
        assert_eq!(super::secondes(60), "1 minute");
        assert_eq!(super::secondes(120), "2 minutes");
    }
}
