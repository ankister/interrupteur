//! Dialogue avec Home Assistant : connexion, WebSocket, création des éléments.

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::Message;

use crate::modele::{Acces, Action, Element, Reglages, Role};

/// Événement que les boutons créés dans Home Assistant envoient au PC.
pub const EVENEMENT: &str = "interrupteur_commande";
pub const VALIDITE_JOURS: i64 = 3650;

#[derive(Debug)]
pub enum Erreur {
    /// Le jeton est révoqué, expiré ou faux.
    Refuse,
    Autre(String),
}

impl std::fmt::Display for Erreur {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Erreur::Refuse => write!(f, "Home Assistant refuse l'accès. Reconnecte-toi."),
            Erreur::Autre(t) => write!(f, "{t}"),
        }
    }
}

impl From<reqwest::Error> for Erreur {
    fn from(e: reqwest::Error) -> Self {
        if e.is_connect() || e.is_timeout() {
            injoignable()
        } else {
            Erreur::Autre(format!("Réponse inattendue de Home Assistant ({})", e.without_url()))
        }
    }
}

pub type Res<T> = Result<T, Erreur>;

fn err<T>(t: impl Into<String>) -> Res<T> {
    Err(Erreur::Autre(t.into()))
}

fn injoignable() -> Erreur {
    Erreur::Autre("Home Assistant ne répond pas à cette adresse.".into())
}

/// « homeassistant.local » devient « http://homeassistant.local:8123 ».
pub fn normaliser_url(saisie: &str) -> Option<String> {
    let s = saisie.trim().trim_end_matches('/');
    if s.is_empty() || s.contains(char::is_whitespace) {
        return None;
    }
    let nu = !s.contains("://");
    let mut url = reqwest::Url::parse(&if nu { format!("http://{s}") } else { s.into() }).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return None;
    }
    if nu && url.port().is_none() {
        url.set_port(Some(8123)).ok()?;
    }
    Some(url.origin().ascii_serialization())
}

fn http() -> Res<reqwest::Client> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(45))
        // Le PC et Home Assistant sont sur le même réseau.
        .no_proxy()
        .build()
        .map_err(Erreur::from)
}

// ---------------------------------------------------------------- WebSocket

type Flux =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub struct Ws {
    flux: Flux,
    id: u64,
    evenements: VecDeque<Value>,
}

impl Ws {
    pub async fn ouvrir(url: &str, jeton: &str) -> Res<Ws> {
        let adresse = format!("{}/api/websocket", url.replacen("http", "ws", 1));
        let limite = Duration::from_secs(10);
        let (flux, _) =
            tokio::time::timeout(limite, tokio_tungstenite::connect_async(adresse.as_str()))
                .await
                .map_err(|_| injoignable())?
                .map_err(|_| injoignable())?;
        let mut ws = Ws { flux, id: 0, evenements: VecDeque::new() };
        ws.lire_avant(limite).await?; // auth_required
        ws.envoyer(json!({"type": "auth", "access_token": jeton})).await?;
        let rep = ws.lire_avant(limite).await?;
        match rep["type"].as_str() {
            Some("auth_ok") => Ok(ws),
            Some("auth_invalid") => Err(Erreur::Refuse),
            _ => err("Home Assistant n'a pas accepté la connexion."),
        }
    }

    async fn envoyer(&mut self, v: Value) -> Res<()> {
        self.flux.send(Message::text(v.to_string())).await.map_err(|_| coupee())
    }

    async fn lire(&mut self) -> Res<Value> {
        loop {
            match self.flux.next().await {
                Some(Ok(Message::Text(t))) => {
                    return serde_json::from_str(&t)
                        .map_err(|_| Erreur::Autre("Réponse illisible de Home Assistant.".into()))
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return Err(coupee()),
                Some(Ok(_)) => {}
            }
        }
    }

    async fn lire_avant(&mut self, limite: Duration) -> Res<Value> {
        tokio::time::timeout(limite, self.lire()).await.map_err(|_| coupee())?
    }

    /// Envoie une commande sans attendre sa réponse.
    pub async fn lancer(&mut self, mut commande: Value) -> Res<u64> {
        self.id += 1;
        commande["id"] = self.id.into();
        self.envoyer(commande).await?;
        Ok(self.id)
    }

    /// Réponse à la commande `id`, ou `None` si elle n'arrive pas à temps.
    pub async fn reponse(&mut self, id: u64, limite: Duration) -> Res<Option<Value>> {
        let fin = tokio::time::Instant::now() + limite;
        loop {
            let v = match tokio::time::timeout_at(fin, self.lire()).await {
                Ok(v) => v?,
                Err(_) => return Ok(None),
            };
            if v["type"] == "event" {
                self.evenements.push_back(v);
            } else if v["id"] == id {
                if v["type"] == "pong" || v["success"] == true {
                    return Ok(Some(v["result"].clone()));
                }
                let m = v["error"]["message"].as_str().unwrap_or("commande refusée");
                return err(format!("Home Assistant : {m}"));
            }
        }
    }

    pub async fn commande(&mut self, commande: Value) -> Res<Value> {
        let id = self.lancer(commande).await?;
        self.reponse(id, Duration::from_secs(30)).await?.ok_or_else(coupee)
    }

    /// Prochain événement reçu ; annulable sans perte.
    pub async fn evenement(&mut self) -> Res<Value> {
        loop {
            if let Some(e) = self.evenements.pop_front() {
                return Ok(e);
            }
            let v = self.lire().await?;
            if v["type"] == "event" {
                return Ok(v);
            }
        }
    }
}

fn coupee() -> Erreur {
    Erreur::Autre("La connexion à Home Assistant a été coupée.".into())
}

// ----------------------------------------------------- Connexion (navigateur)

/// Connexion en cours : une adresse à ouvrir, puis un retour à attendre.
pub struct Connexion {
    url: String,
    client: String,
    secret: String,
    etat: String,
    ecoute: tokio::net::TcpListener,
}

fn alea() -> Res<String> {
    let mut o = [0u8; 32];
    getrandom::fill(&mut o).map_err(|e| Erreur::Autre(e.to_string()))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(o))
}

impl Connexion {
    pub async fn preparer(url: &str) -> Res<Connexion> {
        // Vérifie d'abord qu'un Home Assistant répond, avant d'ouvrir le navigateur.
        let r = http()?.get(format!("{url}/auth/providers")).send().await?;
        if !r.status().is_success() {
            return err("Cette adresse répond, mais ce n'est pas Home Assistant.");
        }
        let ecoute = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| Erreur::Autre(e.to_string()))?;
        let port = ecoute.local_addr().map_err(|e| Erreur::Autre(e.to_string()))?.port();
        Ok(Connexion {
            url: url.into(),
            client: format!("http://127.0.0.1:{port}/"),
            secret: alea()?,
            etat: alea()?,
            ecoute,
        })
    }

    pub fn adresse(&self) -> String {
        let defi = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(Sha256::digest(self.secret.as_bytes()));
        let retour = format!("{}retour", self.client);
        reqwest::Url::parse_with_params(
            &format!("{}/auth/authorize", self.url),
            [
                ("response_type", "code"),
                ("client_id", self.client.as_str()),
                ("redirect_uri", retour.as_str()),
                ("state", self.etat.as_str()),
                ("code_challenge", defi.as_str()),
                ("code_challenge_method", "S256"),
            ],
        )
        .map(String::from)
        .unwrap_or_default()
    }

    async fn attendre_code(&self) -> Res<String> {
        loop {
            let Ok((mut flux, _)) = self.ecoute.accept().await else { continue };
            let mut tampon = Vec::new();
            let mut bloc = [0u8; 2048];
            // Le navigateur ouvre parfois une connexion sans rien envoyer.
            while !tampon.windows(4).any(|w| w == b"\r\n\r\n") && tampon.len() < 16384 {
                match tokio::time::timeout(Duration::from_secs(3), flux.read(&mut bloc)).await {
                    Ok(Ok(n)) if n > 0 => tampon.extend_from_slice(&bloc[..n]),
                    _ => break,
                }
            }
            let requete = String::from_utf8_lossy(&tampon);
            let chemin = requete.split_whitespace().nth(1).unwrap_or("/");
            let lu = reqwest::Url::parse(&format!("http://127.0.0.1{chemin}")).ok();
            let param = |cle: &str| {
                lu.as_ref()?.query_pairs().find(|(k, _)| k == cle).map(|(_, v)| v.into_owned())
            };
            let bon = chemin.starts_with("/retour") && param("state").as_ref() == Some(&self.etat);
            let code = param("code").filter(|_| bon);
            let (statut, texte) = match &code {
                Some(_) => ("200 OK", "C'est fait. Tu peux fermer cet onglet et revenir dans Interrupteur."),
                None => ("404 Not Found", "Page inconnue."),
            };
            let page = format!(
                "<!doctype html><html lang=\"fr\"><meta charset=\"utf-8\"><title>Interrupteur</title>\
                 <body style=\"font:18px sans-serif;display:grid;place-items:center;height:90vh;\
                 background:#222226;color:#fff\"><p>{texte}</p></body></html>"
            );
            let _ = flux
                .write_all(
                    format!(
                        "HTTP/1.1 {statut}\r\nContent-Type: text/html; charset=utf-8\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{page}",
                        page.len()
                    )
                    .as_bytes(),
                )
                .await;
            let _ = flux.shutdown().await;
            if let Some(code) = code {
                return Ok(code);
            }
        }
    }

    /// Attend le retour du navigateur, puis crée le jeton de 10 ans.
    pub async fn terminer(self, machine: &str) -> Res<Acces> {
        let code = tokio::time::timeout(Duration::from_secs(600), self.attendre_code())
            .await
            .map_err(|_| Erreur::Autre("La connexion n'a pas été terminée à temps.".into()))??;
        let client = http()?;
        let r = client
            .post(format!("{}/auth/token", self.url))
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code.as_str()),
                ("client_id", self.client.as_str()),
                ("code_verifier", self.secret.as_str()),
            ])
            .send()
            .await?;
        if !r.status().is_success() {
            return err("Home Assistant n'a pas validé la connexion. Recommence.");
        }
        let v: Value = r.json().await?;
        let court = v["access_token"].as_str().unwrap_or_default();
        let resultat = jeton_longue_duree(&self.url, court, machine).await;
        // L'accès temporaire du navigateur ne sert plus.
        if let Some(rafraichir) = v["refresh_token"].as_str() {
            let _ = client
                .post(format!("{}/auth/revoke", self.url))
                .form(&[("token", rafraichir)])
                .send()
                .await;
        }
        resultat
    }
}

async fn jeton_longue_duree(url: &str, court: &str, machine: &str) -> Res<Acces> {
    let mut ws = Ws::ouvrir(url, court).await?;
    verifier_admin(&mut ws).await?;
    let nom = format!(
        "Interrupteur, {machine} ({})",
        chrono::Local::now().format("%d/%m/%Y %H:%M:%S")
    );
    let jeton = ws
        .commande(json!({
            "type": "auth/long_lived_access_token",
            "client_name": nom,
            "lifespan": VALIDITE_JOURS,
        }))
        .await?;
    let Some(jeton) = jeton.as_str() else {
        return err("Home Assistant n'a pas donné de jeton.");
    };
    Ok(Acces {
        url: url.into(),
        jeton: jeton.into(),
        nom_jeton: nom,
        expire: Some(chrono::Utc::now().timestamp() + VALIDITE_JOURS * 86400),
    })
}

pub async fn verifier_admin(ws: &mut Ws) -> Res<()> {
    let moi = ws.commande(json!({"type": "auth/current_user"})).await?;
    if moi["is_admin"] == true {
        Ok(())
    } else {
        err("Ce compte n'est pas administrateur de Home Assistant.")
    }
}

/// Supprime de Home Assistant le jeton créé par l'application.
pub async fn revoquer(ws: &mut Ws, nom_jeton: &str) -> Res<()> {
    if nom_jeton.is_empty() {
        return Ok(());
    }
    let liste = ws.commande(json!({"type": "auth/refresh_tokens"})).await?;
    for j in liste.as_array().into_iter().flatten() {
        if j["client_name"] == nom_jeton {
            // Supprimer le jeton en cours coupe la connexion : pas de réponse garantie.
            let id = ws
                .lancer(json!({"type": "auth/delete_refresh_token", "refresh_token_id": j["id"]}))
                .await?;
            let _ = ws.reponse(id, Duration::from_secs(3)).await;
        }
    }
    Ok(())
}

// ----------------------------------------------------------- Arrêt en cours

/// État que le PC publie pendant un compte à rebours : l'interrupteur s'affiche
/// alors coupé, et le remettre annule l'arrêt. Il n'est pas enregistré par
/// Home Assistant, donc un redémarrage de celui-ci l'efface sans conséquence.
pub fn entite_arret(pc: &str) -> String {
    format!("binary_sensor.interrupteur_{pc}_arret")
}

/// Dit à Home Assistant quel arrêt est en cours, ou qu'il n'y en a pas.
pub async fn publier_arret(acces: &Acces, pc: &str, nom: &str, action: Option<Action>) -> Res<()> {
    let r = http()?
        .post(format!("{}/api/states/{}", acces.url, entite_arret(pc)))
        .bearer_auth(&acces.jeton)
        .json(&json!({
            "state": if action.is_some() { "on" } else { "off" },
            "attributes": {
                "friendly_name": format!("{nom}, arrêt en cours"),
                "icon": "mdi:timer-sand",
                "action": action,
            },
        }))
        .send()
        .await?;
    if r.status().is_success() {
        Ok(())
    } else {
        err(format!("Arrêt en cours non affiché ({})", r.status()))
    }
}

pub async fn oublier_arret(acces: &Acces, pc: &str) -> Res<()> {
    http()?
        .delete(format!("{}/api/states/{}", acces.url, entite_arret(pc)))
        .bearer_auth(&acces.jeton)
        .send()
        .await?;
    Ok(())
}

// ------------------------------------------------------- Création des éléments

/// À augmenter quand `programme_interrupteur` change : l'interrupteur déjà créé
/// est alors mis à jour, sans changer d'identifiant.
pub const PROGRAMME: u32 = 1;

fn envoi(pc: &str, commande: &str) -> Value {
    json!({"event": EVENEMENT, "event_data": {"pc": pc, "action": commande}})
}

/// Ce que fait l'interrupteur, et quand il s'affiche allumé.
fn programme_interrupteur(pc: &str, reveil: &str, presence: &str) -> Value {
    let arret = entite_arret(pc);
    json!({
        // Un redémarrage ne coupe pas l'interrupteur : le PC revient tout seul.
        "value_template": format!(
            "{{{{ is_state('{presence}', 'on') and not (is_state('{arret}', 'on') \
             and state_attr('{arret}', 'action') in ['eteindre', 'veille']) }}}}"
        ),
        "turn_on": [
            envoi(pc, "rallumer"),
            {"action": "button.press", "target": {"entity_id": reveil}},
        ],
        "turn_off": [envoi(pc, "couper")],
    })
}

/// Accès administrateur le temps d'une opération.
pub struct Atelier {
    pub ws: Ws,
    http: reqwest::Client,
    url: String,
    jeton: String,
}

pub struct Machine<'a> {
    pub id: &'a str,
    pub mac: &'a str,
    pub ip: &'a str,
}

impl Atelier {
    pub async fn ouvrir(acces: &Acces) -> Res<Atelier> {
        Ok(Atelier {
            ws: Ws::ouvrir(&acces.url, &acces.jeton).await?,
            http: http()?,
            url: acces.url.clone(),
            jeton: acces.jeton.clone(),
        })
    }

    async fn post(&self, chemin: &str, corps: &Value) -> Res<Value> {
        let r = self
            .http
            .post(format!("{}/api/config/config_entries/{chemin}", self.url))
            .bearer_auth(&self.jeton)
            .json(corps)
            .send()
            .await?;
        let statut = r.status();
        let v: Value = r.json().await.unwrap_or(Value::Null);
        if statut.is_success() {
            Ok(v)
        } else {
            err(format!("Home Assistant a refusé la création ({statut}, {v})"))
        }
    }

    /// Déroule un assistant de configuration en envoyant chaque réponse.
    async fn assistant(&self, racine: &str, handler: &str, reponses: &[Value]) -> Res<Value> {
        let mut v = self.post(racine, &json!({"handler": handler})).await?;
        for reponse in reponses {
            if v["type"] == "abort" {
                break;
            }
            let id = v["flow_id"].as_str().unwrap_or_default().to_string();
            v = self.post(&format!("{racine}/{id}"), reponse).await?;
        }
        match v["type"].as_str() {
            Some("create_entry") | Some("abort") => Ok(v),
            _ => {
                let id = v["flow_id"].as_str().unwrap_or_default();
                let _ = self
                    .http
                    .delete(format!("{}/api/config/config_entries/{racine}/{id}", self.url))
                    .bearer_auth(&self.jeton)
                    .send()
                    .await;
                err(format!("Home Assistant n'accepte pas ce réglage ({})", v["errors"]))
            }
        }
    }

    pub async fn entrees(&mut self) -> Res<Vec<Value>> {
        let v = self.ws.commande(json!({"type": "config_entries/get"})).await?;
        Ok(v.as_array().cloned().unwrap_or_default())
    }

    async fn entites(&mut self) -> Res<Vec<Value>> {
        let v = self.ws.commande(json!({"type": "config/entity_registry/list"})).await?;
        Ok(v.as_array().cloned().unwrap_or_default())
    }

    /// Crée l'entrée, ou retrouve celle qui existe déjà pour ce PC.
    async fn creer(&mut self, role: Role, r: &Reglages, m: &Machine<'_>, faits: &[Element]) -> Res<(String, bool)> {
        let nom = role.nom(&r.nom);
        let entite = |role: Role| {
            faits.iter().find(|e| e.role == role).map(|e| e.entity_id.clone()).unwrap_or_default()
        };
        let v = match role {
            Role::Reveil => {
                self.assistant("flow", "wake_on_lan", &[json!({"mac": m.mac})]).await?
            }
            Role::Presence => self.assistant("flow", "ping", &[json!({"host": m.ip})]).await?,
            Role::Interrupteur => {
                let (reveil, presence) = (entite(Role::Reveil), entite(Role::Presence));
                let mut programme = programme_interrupteur(m.id, &reveil, &presence);
                programme["name"] = nom.as_str().into();
                self.assistant("flow", "template", &[json!({"next_step_id": "switch"}), programme])
                    .await?
            }
            _ => {
                let commande = role.commande().unwrap_or_default();
                self.assistant("flow", "template", &[
                    json!({"next_step_id": "button"}),
                    json!({"name": nom, "press": [envoi(m.id, commande)]}),
                ])
                .await?
            }
        };
        if v["type"] == "create_entry" {
            return match v["result"]["entry_id"].as_str() {
                Some(id) => Ok((id.into(), true)),
                None => err("Home Assistant n'a pas confirmé la création."),
            };
        }
        // « already_configured » : l'utilisateur avait déjà créé ce réveil ou ce ping.
        let (domaine, repere) = match role {
            Role::Reveil => ("wake_on_lan", m.mac.to_lowercase()),
            _ => ("ping", m.ip.to_string()),
        };
        let trouvee = self.entrees().await?.into_iter().find(|e| {
            e["domain"] == domaine
                && e["title"].as_str().is_some_and(|t| {
                    t.to_lowercase().split_whitespace().any(|mot| mot == repere)
                })
        });
        match trouvee.and_then(|e| e["entry_id"].as_str().map(String::from)) {
            Some(id) => Ok((id, false)),
            None => err(format!("« {nom} » existe déjà dans Home Assistant sous un autre nom.")),
        }
    }

    /// Étiquettes et alias ajoutés dans Home Assistant (pour Alexa, par exemple),
    /// à remettre quand un élément est refait.
    pub async fn personnalisations(&mut self, elements: &[Element]) -> Res<Vec<(Role, Value, Value)>> {
        let mut v = Vec::new();
        for e in elements.iter().filter(|e| e.a_nous && !e.entity_id.is_empty()) {
            let r = self
                .ws
                .commande(json!({"type": "config/entity_registry/get", "entity_id": e.entity_id}))
                .await;
            // Supprimé à la main dans Home Assistant : rien à garder.
            if let Ok(r) = r {
                v.push((e.role, r["labels"].clone(), r["aliases"].clone()));
            }
        }
        Ok(v)
    }

    pub async fn remettre(&mut self, elements: &[Element], gardes: &[(Role, Value, Value)]) {
        for (role, etiquettes, alias) in gardes {
            let Some(e) = elements.iter().find(|e| e.role == *role) else { continue };
            for (cle, valeur) in [("labels", etiquettes), ("aliases", alias)] {
                if !valeur.is_array() {
                    continue;
                }
                let mut c = json!({"type": "config/entity_registry/update", "entity_id": e.entity_id});
                c[cle] = valeur.clone();
                if let Err(e) = self.ws.commande(c).await {
                    eprintln!("Étiquettes ou alias non remis : {e}");
                }
            }
        }
    }

    /// Entité principale d'une entrée ; elle apparaît juste après la création.
    async fn entite_de(&mut self, entry_id: &str, role: Role) -> Res<String> {
        let domaine = match role {
            Role::Interrupteur => "switch.",
            Role::Presence => "binary_sensor.",
            _ => "button.",
        };
        for _ in 0..40 {
            for e in self.entites().await? {
                let id = e["entity_id"].as_str().unwrap_or_default();
                if e["config_entry_id"] == entry_id && id.starts_with(domaine) {
                    return Ok(id.into());
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        err("Home Assistant a créé l'élément, mais ne l'affiche pas.")
    }

    pub async fn pieces(&mut self) -> Res<Vec<(String, String)>> {
        let v = self.ws.commande(json!({"type": "config/area_registry/list"})).await?;
        Ok(v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| Some((a["area_id"].as_str()?.into(), a["name"].as_str()?.into())))
            .collect())
    }

    async fn nommer(&mut self, e: &mut Element, r: &Reglages, piece: &Value) -> Res<()> {
        let nom = e.role.nom(&r.nom);
        self.ws
            .commande(json!({
                "type": "config/entity_registry/update",
                "entity_id": e.entity_id,
                "name": nom,
                "area_id": piece,
            }))
            .await?;
        self.ws
            .commande(json!({
                "type": "config_entries/update", "entry_id": e.entry_id, "title": nom,
            }))
            .await?;
        Ok(())
    }

    /// Donne un identifiant lisible (« button.pc_fixe_reveil ») s'il est libre.
    async fn identifiant(&mut self, e: &mut Element, r: &Reglages) {
        let domaine = e.entity_id.split('.').next().unwrap_or_default();
        let voulu = format!("{domaine}.{}", identifiant_simple(&e.role.nom(&r.nom)));
        if voulu == e.entity_id {
            return;
        }
        let fait = self
            .ws
            .commande(json!({
                "type": "config/entity_registry/update",
                "entity_id": e.entity_id,
                "new_entity_id": voulu,
            }))
            .await;
        if fait.is_ok() {
            e.entity_id = voulu;
        }
    }

    /// Crée ce qui manque, retire ce qui ne sert plus, met noms et pièce à jour.
    /// `elements` est tenu à jour même en cas d'échec en cours de route.
    pub async fn synchroniser(
        &mut self,
        elements: &mut Vec<Element>,
        voulus: &[Role],
        r: &Reglages,
        m: &Machine<'_>,
    ) -> Res<()> {
        let presentes: Vec<String> = self
            .entrees()
            .await?
            .iter()
            .filter_map(|e| e["entry_id"].as_str().map(String::from))
            .collect();
        elements.retain(|e| presentes.contains(&e.entry_id));

        // Réveil et présence d'abord : l'interrupteur s'appuie sur eux.
        let mut ordre = voulus.to_vec();
        ordre.sort_by_key(|x| match x {
            Role::Reveil => 0,
            Role::Presence => 1,
            _ => 2,
        });
        let mut appui_change = false;
        let mut neufs = Vec::new();
        for role in ordre {
            if role == Role::Interrupteur && appui_change {
                if let Some(i) = elements.iter().position(|e| e.role == role) {
                    let ancien = elements.remove(i);
                    self.supprimer(&ancien).await?;
                }
            }
            if elements.iter().any(|e| e.role == role) {
                continue;
            }
            let (entry_id, a_nous) = self.creer(role, r, m, elements).await?;
            let mut e = Element { role, entry_id, entity_id: String::new(), a_nous };
            elements.push(e.clone());
            e.entity_id = self.entite_de(&e.entry_id, role).await?;
            if a_nous {
                self.identifiant(&mut e, r).await;
            }
            if let Some(x) = elements.last_mut() {
                *x = e;
            }
            neufs.push(role);
            appui_change |= matches!(role, Role::Reveil | Role::Presence);
        }

        let mut restants = Vec::new();
        for e in elements.drain(..) {
            if voulus.contains(&e.role) || self.supprimer(&e).await.is_err() {
                restants.push(e);
            }
        }
        *elements = restants;

        let piece = if r.piece.is_empty() {
            Value::Null
        } else {
            let connue = self.pieces().await?.into_iter().find(|(_, n)| *n == r.piece);
            match connue {
                Some((id, _)) => id.into(),
                None => {
                    self.ws
                        .commande(json!({"type": "config/area_registry/create", "name": r.piece}))
                        .await?["area_id"]
                        .clone()
                }
            }
        };
        for e in elements.iter_mut().filter(|e| e.a_nous) {
            self.nommer(e, r, &piece).await?;
        }
        Ok(())
    }

    /// Ne touche pas à ce qui existait avant l'application.
    pub async fn supprimer(&mut self, e: &Element) -> Res<()> {
        if !e.a_nous {
            return Ok(());
        }
        let r = self
            .http
            .delete(format!("{}/api/config/config_entries/entry/{}", self.url, e.entry_id))
            .bearer_auth(&self.jeton)
            .send()
            .await?;
        if r.status().is_success() || r.status().as_u16() == 404 {
            Ok(())
        } else {
            err(format!("Home Assistant n'a pas pu supprimer « {} ».", e.entity_id))
        }
    }

    /// Met à jour un interrupteur créé par une version précédente, sans le refaire :
    /// son identifiant et ses réglages dans Home Assistant restent les mêmes.
    pub async fn reprogrammer(&mut self, elements: &[Element], pc: &str) -> Res<()> {
        let trouve = |role: Role| elements.iter().find(|e| e.role == role);
        let (Some(i), Some(r), Some(p)) =
            (trouve(Role::Interrupteur), trouve(Role::Reveil), trouve(Role::Presence))
        else {
            return Ok(());
        };
        let programme = programme_interrupteur(pc, &r.entity_id, &p.entity_id);
        let v = self.assistant("options/flow", &i.entry_id, &[programme]).await?;
        if v["type"] == "create_entry" { Ok(()) } else { err("Interrupteur non mis à jour.") }
    }

    /// Suit l'adresse IP du PC quand la box la change.
    pub async fn changer_ip(&mut self, e: &Element, ip: &str) -> Res<()> {
        let v = self
            .assistant(
                "options/flow",
                &e.entry_id,
                &[json!({"host": ip, "count": 5, "consider_home": 180})],
            )
            .await?;
        if v["type"] == "create_entry" { Ok(()) } else { err("Adresse IP non mise à jour.") }
    }

    pub async fn etats(&mut self) -> Res<Vec<Value>> {
        let v = self.ws.commande(json!({"type": "get_states"})).await?;
        Ok(v.as_array().cloned().unwrap_or_default())
    }

    /// Demande à Home Assistant de vérifier tout de suite si le PC répond.
    pub async fn rafraichir(&mut self, entity_id: &str) -> Res<()> {
        self.ws
            .commande(json!({
                "type": "call_service", "domain": "homeassistant", "service": "update_entity",
                "service_data": {"entity_id": [entity_id]},
            }))
            .await?;
        Ok(())
    }
}

/// « PC fixe, réveil » devient « pc_fixe_reveil ».
pub fn identifiant_simple(nom: &str) -> String {
    let mut s = String::new();
    for c in nom.to_lowercase().chars() {
        let c = match c {
            'à' | 'â' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' => 'i',
            'ô' | 'ö' => 'o',
            'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            c if c.is_ascii_alphanumeric() => c,
            _ => '_',
        };
        if c != '_' || !(s.is_empty() || s.ends_with('_')) {
            s.push(c);
        }
    }
    let s = s.trim_end_matches('_');
    if s.is_empty() { "pc".into() } else { s.into() }
}

// ------------------------------------------------------------------ Découverte

#[derive(Clone, Debug, PartialEq)]
pub struct Trouve {
    pub nom: String,
    pub url: String,
}

/// Cherche les Home Assistant du réseau local (mDNS).
pub async fn chercher(duree: Duration) -> Vec<Trouve> {
    let mut trouves: Vec<Trouve> = Vec::new();
    let Ok(demon) = mdns_sd::ServiceDaemon::new() else { return trouves };
    if let Ok(recu) = demon.browse("_home-assistant._tcp.local.") {
        let fin = tokio::time::Instant::now() + duree;
        while let Ok(Ok(ev)) = tokio::time::timeout_at(fin, recu.recv_async()).await {
            let mdns_sd::ServiceEvent::ServiceResolved(info) = ev else { continue };
            let texte = |cle: &str| info.get_property_val_str(cle).unwrap_or_default().to_string();
            let interne = normaliser_url(&texte("internal_url"));
            let ip = info.get_addresses_v4().into_iter().next();
            let par_ip = ip.map(|a| format!("http://{a}:{}", info.get_port()));
            let Some(url) = interne.or(par_ip) else { continue };
            let nom = Some(texte("location_name"))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "Home Assistant".into());
            let t = Trouve { nom, url };
            if !trouves.contains(&t) {
                trouves.push(t);
            }
        }
    }
    let _ = demon.shutdown();
    trouves
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adresses() {
        let n = |s| normaliser_url(s);
        assert_eq!(n("homeassistant.local").unwrap(), "http://homeassistant.local:8123");
        assert_eq!(n(" 192.168.1.10:8123/ ").unwrap(), "http://192.168.1.10:8123");
        assert_eq!(n("https://maison.exemple.fr/lovelace").unwrap(), "https://maison.exemple.fr");
        assert_eq!(n("ftp://x"), None);
        assert_eq!(n("a b"), None);
        assert_eq!(n(""), None);
    }

    #[test]
    fn identifiants() {
        assert_eq!(identifiant_simple("PC fixe, réveil"), "pc_fixe_reveil");
        assert_eq!(identifiant_simple("!!"), "pc");
    }
}
