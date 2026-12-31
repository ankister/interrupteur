//! Interface D-Bus du service, vue par l'application et l'agent de session.

pub const APPLICATION: &str = "io.github.ankister.Interrupteur";
pub const SERVICE: &str = "io.github.ankister.Interrupteur.Service";
pub const SESSION: &str = "io.github.ankister.Interrupteur.Session";
pub const CHEMIN: &str = "/io/github/ankister/Interrupteur";

/// Les données structurées circulent en JSON (voir `modele`).
#[zbus::proxy(
    interface = "io.github.ankister.Interrupteur.Service1",
    default_service = "io.github.ankister.Interrupteur.Service",
    default_path = "/io/github/ankister/Interrupteur"
)]
pub trait Service {
    async fn etat(&self) -> zbus::Result<String>;
    async fn regler(&self, reglages: &str) -> zbus::Result<()>;
    async fn relier(&self, acces: &str) -> zbus::Result<()>;
    async fn recreer(&self) -> zbus::Result<()>;
    async fn delier(&self) -> zbus::Result<()>;
    async fn pieces(&self) -> zbus::Result<Vec<String>>;
    async fn tester(&self) -> zbus::Result<()>;
    async fn annuler(&self) -> zbus::Result<()>;
    async fn maintenant(&self) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn change(&self) -> zbus::Result<()>;
    /// JSON d'un `modele::Arret`, ou chaîne vide quand il n'y en a plus.
    #[zbus(signal)]
    async fn arret(&self, arret: &str) -> zbus::Result<()>;
}

/// Texte lisible d'une erreur renvoyée par le service.
pub fn texte_erreur(e: &zbus::Error) -> String {
    match e {
        zbus::Error::MethodError(nom, detail, _) => match nom.as_str() {
            "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.NameHasNoOwner"
            | "org.freedesktop.DBus.Error.Spawn.ServiceNotFound" => {
                "Le service Interrupteur ne tourne pas.".into()
            }
            _ => detail.clone().unwrap_or_else(|| nom.to_string()),
        },
        autre => autre.to_string(),
    }
}
