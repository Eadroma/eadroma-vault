# Eadroma Vault

[![CI](https://github.com/Eadroma/eadroma-vault/actions/workflows/ci.yml/badge.svg)](https://github.com/Eadroma/eadroma-vault/actions/workflows/ci.yml) · [Télécharger la version Linux](https://github.com/Eadroma/eadroma-vault/releases/latest)

Un panneau GTK 4 en Rust pour retrouver un compte et copier son code temporaire sous Wayland. Les données restent dans un coffre KDBX local. Aucun compte en ligne ni application KeePassXC requis.

> **Version expérimentale.** Le code n’a pas fait l’objet d’un audit indépendant. Conservez une sauvegarde chiffrée hors du PC et vos codes de récupération avant de migrer. Pour les comptes critiques, privilégiez un second facteur séparé.

## Installer sur Arch Linux ou Omarchy

Le binaire x86-64 vise Arch Linux à jour. Installez les bibliothèques nécessaires et téléchargez les deux fichiers de la [dernière release](https://github.com/Eadroma/eadroma-vault/releases/latest) dans un même dossier.

```bash
sudo pacman -S --needed gtk4 gtk4-layer-shell
sha256sum -c SHA256SUMS
tar -xzf eadroma-vault-linux-x86_64.tar.gz
cd eadroma-vault-linux-x86_64
bash install.sh
~/.local/bin/eadroma-vault
```

Le script installe un binaire et une entrée de menu dans votre dossier personnel. Sur Omarchy (`omarchy-shell` présent), l’entrée de menu lance le coffre avec `EADROMA_OMARCHY=1`. Une entrée de menu existante différente est d’abord sauvegardée en `.bak`, et le script affiche son chemin. La somme de contrôle détecte une archive corrompue. Elle ne prouve pas l’identité de l’auteur.

## Utilisation

| Action | Résultat |
| --- | --- |
| Codes 2FA | Filtre les comptes dotés d’une 2FA : champ `otp`, champs KeePass 2 `TimeOtp-*` (secret Base32, UTF-8, Hex ou Base64, longueur, période, HMAC-SHA-1, -256 ou -512) ou ancien format KeePassXC `TOTP Seed` et `TOTP Settings` |
| Clic sur un code 2FA | Copie le code actuel, effacé du presse-papiers après 15 s s’il y est encore. Le panneau reste ouvert et affiche « Copié » ou « Copie impossible » |
| Clic sur un mot de passe | Copie le mot de passe, sans saisie : après le masquage, le focus pourrait aller à une autre fenêtre |
| ＋ ou ✎ | Crée ou modifie une entrée. Accepte une clé Base32 ou une URI `otpauth://totp/`. Les champs mot de passe et clé 2FA sont vidés après « Enregistrer », que l’enregistrement réussisse ou non, et après « Annuler » |
| Clic extérieur, Masquer ou Échap | Conserve la session en mémoire. Relancez le programme pour rouvrir le panneau |
| Verrouiller | Termine le processus et sa session, comme le verrouillage automatique et le verrouillage d’Omarchy |
| Verrouillage automatique | Termine le processus après 5 minutes sans action sur le panneau visible, ou 2 minutes après le masquage. Une touche, un clic ou un mouvement de souris sur le panneau remet le délai à zéro. Le temps de veille compte : au réveil, si le délai est dépassé, le premier appui sur le raccourci peut fermer la session expirée ; appuyez alors une seconde fois pour afficher l’écran de déverrouillage |
| Dissocier ce PC | Visible quand ce PC est associé à l’empreinte. Demande l’authentification Polkit, efface la copie scellée, puis retire l’association. Si l’authentification est annulée ou échoue, le PC reste associé |

Une copie porte l’indication de confidentialité KDE. Le panneau libère son presse-papiers après 15 secondes si la sélection n’a pas changé. Une autre application peut lire ou conserver le contenu pendant ce délai.

## Importer un coffre

Avant la création du coffre local, lancez le programme avec le chemin du fichier KDBX protégé par mot de passe. Utilisez son mot de passe actuel.

```bash
EADROMA_VAULT_IMPORT="$HOME/Documents/exemple.kdbx" ~/.local/bin/eadroma-vault
```

Répétez la commande jusqu’à la première sauvegarde. Celle-ci écrit un nouveau fichier dans `~/.local/share/eadroma-vault/vault.kdbx`. Le programme vérifie la relecture et les champs principaux avant le remplacement. Lors des modifications suivantes, la version précédente reste dans `vault.kdbx.bak`. Une modification concurrente détectée bloque l’écriture. Évitez les écritures simultanées.

Les nouveaux coffres utilisent KDBX 4, AES-256 et Argon2id. Les fichiers clés, HOTP, les codes Steam et les fonctions avancées des autres éditeurs ne sont pas pris en charge. Après l’import, le panneau indique combien d’entrées 2FA sont ignorées, avec leur titre. Gardez le fichier original.

## Empreinte et TPM 2.0 en option

Sur un PC Linux avec systemd, TPM 2.0, Polkit et un lecteur configuré dans PAM, examinez les scripts fournis puis exécutez depuis le dossier extrait.

```bash
sudo bash biometric.sh
```

**L’empreinte ne remplace pas le mot de passe maître et ne le protège pas davantage.** Elle libère une copie du mot de passe scellée par le TPM de ce PC. Toute personne ou tout programme qui obtient l’authentification Polkit du compte sur ce PC (empreinte, ou mot de passe du compte si le système l’accepte) peut donc ouvrir le coffre. Root peut aussi ouvrir la copie scellée sans Polkit : elle est chiffrée avec la clé système et le TPM (`host+tpm2`), tous deux accessibles à root sur ce PC. Ce choix privilégie le confort d’un déverrouillage rapide sur un poste personnel : la copie ne sert que sur ce PC, avec cette politique Secure Boot, et le mot de passe maître reste nécessaire partout ailleurs et après une dissociation. N’associez pas un PC partagé ou dont le compte est faiblement protégé.

Cochez **Associer ce PC** et ouvrez le coffre avec le mot de passe maître une fois. Le composant privilégié protège une copie du mot de passe avec `systemd-creds`, une clé système et le TPM lié au PCR 7. Le fichier chiffré se trouve sous `/var/lib/eadroma-vault`. Polkit demande une authentification locale pour le restituer. Le système peut aussi accepter le mot de passe du compte. Ne validez jamais une demande inattendue. Un changement de TPM ou de politique Secure Boot peut imposer une nouvelle association.

Pour révoquer l’association, utilisez **Dissocier ce PC** dans le panneau ouvert. Sans le panneau, fermez le coffre puis lancez cette commande. Dans les deux cas, le fichier `device-linked` n’est retiré que si l’effacement réussit.

Si la copie scellée a disparu, **Déverrouiller avec mon empreinte** le signale et affiche **Dissocier ce PC** sur l’écran de déverrouillage, avec la même confirmation Polkit. Après une mise à jour depuis une version antérieure, relancez `sudo bash biometric.sh` : l’ancien composant privilégié ne distingue pas ce cas et le panneau garde alors le message général.

```bash
pkexec /usr/local/libexec/eadroma-unseal forget && rm -f ~/.local/share/eadroma-vault/device-linked
```

**Masquer laisse le coffre déchiffré en mémoire, environ 2 minutes.** Sur Omarchy, lancez avec `EADROMA_OMARCHY=1` pour terminer aussi le processus dès que `omarchy-shell lock isLocked` répond exactement `true`. Une erreur, un délai dépassé ou une autre réponse ne ferment pas le coffre : le verrouillage automatique prend alors le relais. Ailleurs, verrouillez manuellement avant de quitter le poste. Le mot de passe maître reste indispensable pour récupérer le coffre.

### Mémoire et swap

Le programme garde le mot de passe maître dans une mémoire effacée à la libération (`Zeroizing`) et interdit les vidages mémoire du processus (`PR_SET_DUMPABLE`). Il ne verrouille pas sa mémoire en RAM (`mlockall`) : une partie peut donc passer dans le swap. Utilisez un swap chiffré ou zram. Les champs de saisie GTK gardent aussi leur texte dans des tampons qui ne sont pas effacés : vider les champs réduit la durée d’exposition, sans garantir l’effacement.

## Compiler et tester

```bash
sudo pacman -S --needed base-devel rust gtk4-layer-shell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked --release
bash packaging/archive.sh
```

Pour vérifier le verrouillage automatique sans attendre, un build de débogage (`cargo build`) lit `EADROMA_VAULT_TEST_IDLE_SECS=visible,masqué`, en secondes, par exemple `20,10`. Cette variable est réservée aux tests : le build de production (`--release`) l’ignore et garde 5 et 2 minutes.

La CI vérifie le code, exécute notamment le vecteur TOTP de la RFC 6238 et les tests de sauvegarde, puis produit une archive dans `dist/`. Les signalements de bogues doivent utiliser uniquement des données fictives.

## Contribuer

Chaque PR a dans sa description une section `## Changelog` : 1 ou 2 phrases en français (300 caractères au plus) sur ce qui change à l’usage, ou « Aucun changement visible ». Sinon, le contrôle `changelog` échoue. Les PR ouvertes par Dependabot en sont exemptées : le contrôle y réussit sans section. Pour les autres, il exécute le script de la branche de base, pas celui de la PR ; le fichier `changelog.yml`, lui, est lu dans la PR : relisez toute modification de ce fichier.

Après la fusion, le workflow `changelog-update.yml` ajoute cette phrase à [CHANGELOG.md](CHANGELOG.md), sous « Ajouté » (`feat`), « Corrigé » (`fix`) ou « Modifié » (autre type de titre). Ne modifiez pas ce fichier dans une PR.

La CI passe aussi shellcheck et actionlint. La mise à jour d’actionlint est manuelle, car Dependabot ne la voit pas : changez ensemble `VERSION` et `SHA256` dans `ci.yml`, avec la somme publiée dans la release.
