//! Passerelle entre la fenêtre (boucle GTK) et les appels réseau (tokio).

use gtk::glib;
use interrupteur::dbus::{texte_erreur, ServiceProxy};
use interrupteur::modele::{Acces, Etat, Reglages};
use std::future::Future;
use std::sync::OnceLock;
use tokio::runtime::Runtime;

fn moteur() -> &'static Runtime {
    static M: OnceLock<Runtime> = OnceLock::new();
    M.get_or_init(|| Runtime::new().expect("moteur tokio"))
}

/// Exécute `f` hors de la boucle GTK, puis `suite` dans la fenêtre.
pub fn faire<T, F>(f: F, suite: impl FnOnce(T) + 'static)
where
    T: Send + 'static,
    F: Future<Output = T> + Send + 'static,
{
    let tache = moteur().spawn(f);
    glib::spawn_future_local(async move {
        if let Ok(v) = tache.await {
            suite(v);
        }
    });
}

pub type Res<T> = Result<T, String>;

async fn service() -> Res<ServiceProxy<'static>> {
    static P: tokio::sync::OnceCell<ServiceProxy<'static>> = tokio::sync::OnceCell::const_new();
    P.get_or_try_init(|| async {
        ServiceProxy::new(&zbus::Connection::system().await?).await
    })
    .await
    .cloned()
    .map_err(|e: zbus::Error| texte_erreur(&e))
}

fn lisible<T>(r: zbus::Result<T>) -> Res<T> {
    r.map_err(|e| texte_erreur(&e))
}

pub async fn etat() -> Res<Etat> {
    let t = lisible(service().await?.etat().await)?;
    serde_json::from_str(&t).map_err(|_| {
        "Le service et l'application n'ont pas la même version. Redémarre le PC.".to_string()
    })
}

pub async fn regler(r: Reglages) -> Res<()> {
    let t = serde_json::to_string(&r).map_err(|e| e.to_string())?;
    lisible(service().await?.regler(&t).await)
}

pub async fn relier(a: Acces) -> Res<()> {
    let t = serde_json::to_string(&a).map_err(|e| e.to_string())?;
    lisible(service().await?.relier(&t).await)
}

pub async fn recreer() -> Res<()> {
    lisible(service().await?.recreer().await)
}

pub async fn delier() -> Res<()> {
    lisible(service().await?.delier().await)
}

pub async fn pieces() -> Res<Vec<String>> {
    lisible(service().await?.pieces().await)
}

pub async fn tester() -> Res<()> {
    lisible(service().await?.tester().await)
}

pub async fn annuler() -> Res<()> {
    lisible(service().await?.annuler().await)
}

/// Appelle `suite` à chaque changement annoncé par le service.
pub fn surveiller(suite: impl Fn() + 'static) {
    use futures_util::StreamExt;
    let (envoi, mut recu) = tokio::sync::mpsc::channel::<()>(8);
    moteur().spawn(async move {
        loop {
            if let Ok(p) = service().await {
                if let Ok(mut s) = p.receive_change().await {
                    while s.next().await.is_some() {
                        if envoi.send(()).await.is_err() {
                            return;
                        }
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
    });
    glib::spawn_future_local(async move {
        while recu.recv().await.is_some() {
            suite();
        }
    });
}

/// Commande système dont seul le succès compte.
pub async fn commande(programme: &'static str, args: &'static [&'static str]) -> Res<()> {
    let s = tokio::process::Command::new(programme)
        .args(args)
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if s.status.success() {
        return Ok(());
    }
    let t = String::from_utf8_lossy(&s.stderr).trim().to_string();
    Err(if t.is_empty() { "La commande a échoué.".into() } else { t })
}

/// Juste après l'installation, l'agent n'a pas encore démarré avec la session.
pub fn lancer_agent() {
    moteur().spawn(async {
        let voisin = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join("interrupteur-session")));
        for chemin in voisin.into_iter().chain(["/usr/libexec/interrupteur-session".into()]) {
            if chemin.is_file() {
                if let Ok(mut e) = tokio::process::Command::new(chemin).spawn() {
                    let _ = e.wait().await;
                }
                return;
            }
        }
    });
}
