# SuperTéléchargeur

Gestionnaire de téléchargements libre, écrit en Rust, pour Windows, macOS et
Linux : téléchargements découpés en plusieurs connexions, reprise après
interruption, file d'attente, intégration aux navigateurs.

## Ce qu'il sait télécharger

| Source | Détails |
| --- | --- |
| HTTP / HTTPS | plusieurs connexions par fichier, découpage dynamique, reprise |
| FTP, FTPS | `ftp://`, `ftps://` (TLS explicite, implicite sur le port 990), reprise |
| BitTorrent | liens `magnet:` et fichiers `.torrent` (en ligne ou déposés sur la fenêtre) |
| Vidéo HLS | `.m3u8`, meilleure qualité, AES-128, reprise |
| Vidéo DASH, HLS à son séparé | assemblées par [ffmpeg](https://ffmpeg.org), que l'application propose d'installer |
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
autres pairs, comme le veut le protocole ; le partage s'arrête quand le
téléchargement est terminé. Par défaut, aucun port n'est ouvert aux
connexions entrantes ; l'option « accepter les connexions entrantes » en
ouvre un et demande au routeur (UPnP) de le laisser passer.

## Files d'attente

En plus de la file principale, on peut créer des files nommées (menu
Téléchargements → « Files d'attente… »), chacune avec son nombre de
téléchargements simultanés et sa plage horaire.

## Licence

[MIT](LICENSE).
