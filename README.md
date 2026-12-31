<p align="center"><img src="data/io.github.ankister.Interrupteur.svg" width="96" alt=""></p>
<h1 align="center">Interrupteur</h1>
<p align="center">Allumer et éteindre un PC Fedora depuis Home Assistant, sans toucher à un fichier YAML.</p>

<p align="center"><img src="captures/etat.png" width="560" alt="Page État : tout est prêt, avec le test complet et les dernières commandes"></p>

## Ce que ça fait

- **Allume** le PC par le réseau (Wake-on-LAN) et l'**éteint**, avec un seul interrupteur dans Home Assistant.
- **Prévient avant l'arrêt** : 30 secondes pour annuler, réglables, depuis le PC ou depuis Home Assistant.
- **Marche sans session ouverte**, même si le PC est resté sur l'écran de connexion.
- **Attend la fin d'une mise à jour** `dnf` avant de couper.
- **Se vérifie tout seul** : le test complet éteint le PC, puis Home Assistant le rallume.
- **Se met à jour** depuis ce dépôt.

<p align="center"><img src="captures/notification.png" width="560" alt="Notification : Ce PC s'éteint dans 30 secondes, Annuler ou Éteindre maintenant"></p>

## Installer

Télécharge le fichier `.rpm` de ta version de Fedora (`fc44` ou `fc45`) dans les [versions publiées](https://github.com/ankister/interrupteur/releases/latest), puis :

```bash
sudo dnf install ./interrupteur-*.rpm
```

Il faut une Home Assistant récente (essayé avec la 2026.12), sur le même réseau que le PC, et un compte administrateur.

## Relier à Home Assistant

1. Ouvre **Interrupteur**. Ton Home Assistant s'affiche s'il est sur le réseau ; sinon, saisis son adresse.
2. Clique sur **Se connecter dans le navigateur** et identifie-toi.
3. C'est tout : l'interrupteur et ses boutons sont créés. La connexion reste valable 10 ans.

<table>
<tr>
<td><img src="captures/connexion.png" alt="Premier lancement"></td>
<td><img src="captures/ha.png" alt="Page Home Assistant"></td>
</tr>
</table>

Dans Home Assistant, ajoute « PC fixe » à ton tableau de bord :

<p align="center"><img src="captures/home-assistant.png" width="560" alt="L'interrupteur et ses boutons dans Home Assistant"></p>

### Annuler un arrêt

Pendant le compte à rebours, l'interrupteur s'affiche coupé dans Home Assistant. Pour garder le PC allumé, **remets l'interrupteur**, ou appuie sur le bouton **annuler l'arrêt**. Seul ce bouton annule un redémarrage, car l'interrupteur reste alors allumé.

Si une automatisation réagit à l'interrupteur coupé, elle se déclenche donc dès le début du compte à rebours. Pour attendre que le PC ne réponde plus, utilise l'élément « présence ».

## Pour que l'allumage marche

L'application active le Wake-on-LAN dans Fedora et le garde actif. Deux réglages du **BIOS** restent à faire à la main :

- activer « Wake on LAN » (parfois « Power On By PCI-E ») ;
- désactiver « ErP » ou « Deep Sleep ».

Lance ensuite le **test complet** dans la page État.

<table>
<tr>
<td><img src="captures/allumage.png" alt="Page Allumage"></td>
<td><img src="captures/extinction.png" alt="Page Extinction"></td>
</tr>
</table>

## En Wi-Fi

Un PC complètement éteint ne peut pratiquement pas être rallumé par le Wi-Fi. L'application s'adapte à la carte :

| Carte Wi-Fi | Dans Home Assistant |
| --- | --- |
| Sait réveiller le PC | L'interrupteur met en veille et réveille, avec un bouton pour éteindre complètement |
| Ne sait pas | Des boutons Éteindre et Redémarrer, sans allumage |

<p align="center"><img src="captures/wifi-sans-reveil.png" width="560" alt="Page Allumage en Wi-Fi, carte non compatible"></p>

## Mises à jour

L'application regarde chaque jour si une nouvelle version est publiée ici, puis l'installe quand tu cliques sur **Mettre à jour**. Elle vérifie l'empreinte du fichier avant de l'installer. La vérification quotidienne se coupe dans le menu.

## Bon à savoir

- L'élément « présence » peut avoir jusqu'à une trentaine de secondes de retard à l'extinction.
- L'accès à Home Assistant est un jeton **administrateur**. Il est rangé dans `/var/lib/interrupteur`, lisible par root seulement, et se révoque depuis ton profil Home Assistant.
- Tout administrateur de Home Assistant peut éteindre le PC.
- Aucun port n'est ouvert sur le PC : c'est lui qui se connecte à Home Assistant.

## Désinstaller

Dans la page Home Assistant, clique d'abord sur **Tout retirer de Home Assistant**, puis :

```bash
sudo dnf remove interrupteur
sudo rm -r /var/lib/interrupteur
```

## Compiler

GitHub compile le RPM à chaque envoi sur `main` ([résultats](https://github.com/ankister/interrupteur/actions)). Pour publier une nouvelle version, change `version` dans `Cargo.toml` et `Cargo.lock` (`cargo build` met ce dernier à jour) : elle est publiée automatiquement.

À la main, sur Fedora :

```bash
sudo dnf install cargo gcc gtk4-devel libadwaita-devel openssl-devel
cargo build --release
```

Trois programmes en Rust : `interrupteur` (la fenêtre, GTK 4 et libadwaita), `interrupteur-service` (le service système) et `interrupteur-session` (la notification avant l'arrêt).

## Licence

[MIT](LICENSE)
