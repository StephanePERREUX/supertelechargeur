# SuperTéléchargeur

Gestionnaire de téléchargements libre, écrit en Rust, pour Windows, macOS et
Linux : téléchargements découpés en plusieurs connexions, reprise après
interruption, file d'attente, intégration aux navigateurs.

## Ce qu'il sait télécharger

| Source | Détails |
| --- | --- |
| HTTP / HTTPS | plusieurs connexions par fichier, découpage dynamique, reprise |
| FTP, FTPS | `ftp://`, `ftps://` (TLS explicite, implicite sur le port 990), reprise |
| Metalink | fichiers `.meta4` et `.metalink` décrivant un seul fichier : ses miroirs et son empreinte |
| BitTorrent | liens `magnet:` et fichiers `.torrent` (en ligne ou déposés sur la fenêtre) |
| Vidéo HLS | `.m3u8`, meilleure qualité, AES-128, reprise |
| Vidéo DASH, HLS à son séparé | assemblées par [ffmpeg](https://ffmpeg.org), que l'application propose d'installer |
| YouTube | l'adresse d'une vidéo ou d'un Short, en MP4 et dans la meilleure qualité, avec [yt-dlp](https://github.com/yt-dlp/yt-dlp) et ffmpeg, que l'application propose d'installer |
| Un site entier | l'aspirateur de site liste les fichiers liés depuis une page, jusqu'à une profondeur choisie |

Et aussi : limite de débit, vérification SHA-256, identifiant et mot de passe,
plage horaire, proxy, rangement par type de fichier, commande en fin de
téléchargement, interface en français et en anglais, thème sombre.

## Organisation

| Dossier | Rôle |
| --- | --- |
| `crates/dm-core` | le moteur et la file d'attente, sans interface |
| `crates/dm-gui` | l'application (`supertelechargeur`), avec [iced](https://iced.rs) |
| `crates/dm-cli` | la ligne de commande (`dm`) |
| `crates/dm-host` | le pont avec les navigateurs (`supertelechargeur-host`) |
| `extension/` | l'extension pour Chrome, Edge, Brave et Firefox |

## Construire

```sh
cargo build --release
cargo test --workspace
```

Les programmes sont dans `target/release`. Pour relier les navigateurs :
menu Aide → « Intégration aux navigateurs… » dans l'application (ou
`supertelechargeur-host install`), puis charger le dossier `extension/` (voir
`extension/README.md`).

### Paquets

- **Windows** : `iscc /DAppVersion=0.1.0 packaging\windows\supertelechargeur.iss`
  (Inno Setup) produit un installateur par utilisateur, sans droits
  d'administrateur, qui enregistre aussi la passerelle des navigateurs.
- Pousser une étiquette `v0.1.0` lance `.github/workflows/release.yml`, qui
  construit l'installateur Windows, une archive portable et les archives
  macOS et Linux, et les attache à un brouillon de version.
- L'icône se régénère avec `python assets/make_icon.py`.

## Ligne de commande

```sh
dm https://exemple.org/fichier.iso -o Téléchargements -n 8
dm "magnet:?xt=urn:btih:…"
dm https://exemple.org/docs/ --grab --depth 2 --ext pdf,zip
```

## BitTorrent

Dans la fenêtre d'ajout, « Choisir le contenu… » liste les fichiers d'un
torrent pour n'en télécharger qu'une partie. Les colonnes « Débit » et
« Envoi » donnent les débits de réception et d'émission ; la limite d'envoi
se règle dans les options.

Pendant un téléchargement, les morceaux déjà reçus sont partagés avec les
autres pairs, comme le veut le protocole. Le partage s'arrête quand le
téléchargement est terminé, sauf avec l'option « partager une fois terminé » :
il continue alors jusqu'au pourcentage envoyé choisi (100 % = autant envoyé
que reçu, 0 = sans limite), jusqu'à « Arrêter », ou jusqu'à la fermeture de
l'application. Il ne reprend pas au lancement suivant.

Par défaut, aucun port n'est ouvert aux connexions entrantes ; l'option
« accepter les connexions entrantes » en ouvre un et demande au routeur
(UPnP) de le laisser passer. Le port peut être choisi ; s'il est déjà pris
(par un autre torrent en cours, par exemple), un port libre est utilisé.

## Plusieurs sources pour un même fichier

Un fichier web peut venir de plusieurs serveurs à la fois : les connexions se
répartissent selon la vitesse de chacun, et une source trop lente ou en panne
est abandonnée au profit des autres.

- Les miroirs annoncés par le serveur (en-têtes `Link`, Metalink) sont
  utilisés automatiquement pour les fichiers de 4 Mo et plus ; une option
  permet de s'en passer.
- Clic droit → « Propriétés » permet d'ajouter une autre adresse du même
  fichier, ou de chercher des copies sur Internet. La recherche ne part que
  sur demande, envoie le nom du fichier au moteur choisi dans les options
  (DuckDuckGo par défaut), et rien n'est utilisé sans votre accord. Elle ne
  trouve que ce que le moteur connaît, donc souvent rien.
- En ligne de commande : `--mirror ADRESSE` (répétable), `--no-mirrors`.

Une source n'est utilisée que si sa taille et des extraits de son contenu
correspondent au fichier. Cela écarte les autres versions, mais ne prouve pas
que chaque octet est identique : seule une empreinte SHA-256, donnée par vous
ou annoncée par le serveur, le vérifie. Si elle ne correspond pas, le fichier
est repris depuis le serveur d'origine seul. Les cookies et mots de passe ne
sont jamais envoyés aux autres sources.

## Files d'attente

En plus de la file principale, on peut créer des files nommées (menu
Téléchargements → « Files d'attente… »), chacune avec son nombre de
téléchargements simultanés et sa plage horaire.

## Archives, doublons, mises à jour

- Quand une archive ZIP, RAR ou 7z se termine, l'application propose de
  l'extraire dans un dossier à côté d'elle (aussi : menu Fichier → « Extraire
  l'archive »). Le ZIP est lu directement ; RAR et 7z passent par un
  programme déjà installé : 7-Zip, unrar, ou le `tar` du système.
- Une adresse déjà présente dans la liste est signalée avant d'être ajoutée
  une seconde fois. Un lien envoyé deux fois par le navigateur pendant qu'il
  attend ou se télécharge n'est pas mis deux fois en file.
- Au démarrage, l'application demande à GitHub si une version plus récente
  est publiée (désactivable dans Aide → « Rechercher des mises à jour… »).
  Sous Windows elle télécharge l'installateur et le lance ; ailleurs elle
  ouvre la page de téléchargement.

## Extension : publication

`python packaging/extension/build.py` prépare les archives pour le Chrome Web
Store et pour Firefox ; la marche à suivre est dans
[packaging/extension/STORE.md](packaging/extension/STORE.md), et ce que fait
l'extension des données dans [docs/PRIVACY.md](docs/PRIVACY.md).

## Licence

[MIT](LICENSE).
