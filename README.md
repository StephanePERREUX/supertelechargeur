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
`supertelechargeur-host install`, puis charger le dossier `extension/` (voir
`extension/README.md`).

## Ligne de commande

```sh
dm https://exemple.org/fichier.iso -o Téléchargements -n 8
dm "magnet:?xt=urn:btih:…"
dm https://exemple.org/docs/ --grab --depth 2 --ext pdf,zip
```

## BitTorrent

Pendant un téléchargement, les morceaux déjà reçus sont partagés avec les
autres pairs, comme le veut le protocole ; le partage s'arrête quand le
téléchargement est terminé. Aucun port n'est ouvert aux connexions entrantes.

## Licence

[MIT](LICENSE).
