# Standard logins and backups

[Home](../README.md) · [Storage locations](sharing.md) · [Vault commands](cli.md#vault-commands)

Vault logins work with SSH, SFTP, Mosh, the three tunnel modes, RDP, VNC, FTP and AWS S3 sessions.

A saved session can refer to an alias such as `ops`. Two colleagues can open the same `Office/Build` session and each use their own username, password and SSH key. Only the alias belongs in the shared session. Leave **Username** and **Identity file** blank if they are personal.

## Passwords and credentials

Back up any older vault before you edit it. Signalmast 0.6 and later read version 1 and write version 2. Releases before 0.6 cannot open version 2. Upgrade everyone who uses a shared vault before making the first change.

**Passwords** lists server logins by protocol, username, server and port. Select **New** to add one. Choose a unique name so a session can reference the entry. When connecting, Signalmast checks the protocol, server, effective port and identity path against the saved target.

**Credentials** contains reusable named accounts and keys. These can be selected on multiple servers. Check the destination before confirming the login.

## Create and use a login

1. Check **Settings**. The vault path must be an absolute path to a separate file. Its parent folder must exist and be writable. The default is `personal.vault` beside the executable.
2. Select **Vault**. For a new file, enter and confirm the master password or PIN and choose **Create new vault**. For an existing file choose **Unlock**. If you expected an existing vault but see the creation form, check the selected path and file synchronization first.
3. Select **Credentials → New**. Give the entry a unique alias. Enter a username and a password or key passphrase. Under **SSH key pair**, paste the key text or supply key file paths. Paths import the contents when saved. Leave paths empty to keep pasted text.
4. To require a second password, select **Require a separate item password** and confirm it. Save the entry. Closing the vault panel leaves the vault unlocked.
5. Edit an SSH, SFTP, Mosh, tunnel, RDP, VNC, FTP or AWS S3 session. Open the **Saved login** list. It also unlocks the vault or manages entries without losing the session draft. Choose an entry, or **No saved login** for manual login. Save the session.
6. Open the session. Review the host, port and jump host before selecting **Connect with this login**. Unlock the vault and enter the item password if requested.

![Credential picker](../screenshots/windows-picker.png)

For AWS S3, store the access key ID as the user name and the secret access key as the password. The VNC password sign-in uses only the password, and only its first 8 characters. VNC account sign-ins also use the user name.

A nonempty vault username takes precedence over the session username. A vault private key replaces the session identity path for that connection. The public key is stored for reference. Signalmast does not install it on servers.

## Password saving

In session settings with no credential selected, choose **Connect with password**, **Connect with key passphrase** or, for S3, **Connect with secret key**. The **Always**, **Never** and **Ask** preferences apply to that prompt. **Ask** is the default. Saving a passphrase also requires **Save SSH key passphrases too**. Preferences are local. Explicitly creating or editing entries in the vault is independent of these preferences.

**Save and connect** adds a new entry before starting the connection. A failed connection may leave a saved password. Pick the matching entry and save the session if you want to associate it permanently. Terminal input and native client prompts are never recorded. With a configured SSH identity, the supplied secret answers a key passphrase prompt only.

## Key types

Use **SSH key pair** for private and public keys. With a private key, the password field is its passphrase. RDP requires a password entry. VNC, FTP and S3 use the password, not the key. Public keys alone and entries containing only **Other key or token** are storage-only. Use **Edit** and expand **Other key or token** to view or replace UTF-8 key material. No automatic token injection occurs. Protected entries are checked after item unlock.

## Change or remove a login

Search by alias or username, or select **Protected only**. Protected usernames stay hidden. Select a row and choose **Edit**, or double-click the row.

To change the vault password, back up the vault first. Unlock it, choose **Master password settings**, enter the current password and confirm the replacement. Individual item passwords stay the same. Older backups still need the old master password.

For a protected entry, enter its item password and unlock the credential. Updating an alias changes what every referencing session will use on its next connection. To rename an alias, create the replacement, update the sessions and verify access before deleting the old entry. Deleting a credential leaves its session references in place.

**Show password** reveals a selected standard password for 15 seconds. **Delete all** requires the master password and removes unprotected entries on the current tab, even rows hidden by filters. Delete protected items individually with their own passwords. **Export to file** writes an encrypted snapshot of both tabs to a new absolute path. It refuses to overwrite an existing backup.

Use **Lock vault** in the panel or **Lock vault** in the status bar when finished. Signalmast also locks after 15 minutes without app input. Locking does not end existing connections. Close the tabs separately to end them.

## Connection behavior

- **SSH, Mosh and tunnels** use OpenSSH for the login. A new server first shows its fingerprint in the terminal: check it and type `yes`. The vault then answers one password or key-passphrase prompt, within two minutes and only for the server of the session. Other questions, such as a one-time code or a rejected password, appear in the terminal for you to answer.
- **Jump hosts** cannot be combined with a stored password or passphrase. Use an agent and a login with an empty password field, or connect interactively.
- **SSH private keys** are written to a temporary file for OpenSSH. Only your user account can open the file. Before 0.9, OpenSSH could refuse it (`UNPROTECTED PRIVATE KEY FILE`) when the temporary folder was shared. The file lasts for the tab or CLI session and is removed on normal close. An abrupt exit can leave a copy behind. Prefer passphrase-protected keys.
- **VNC, FTP and S3** logins go to the built-in clients of the desktop app. `signalmast-cli connect` does not pass their passwords to external clients. FTP without TLS and many VNC servers send data unencrypted. Signalmast asks once per server before it sends a vault password that way.
- **RDP** uses a saved password for the initial embedded connection. Linux requires a username. External desktop clients and reconnects handle prompts independently. The CLI rejects RDP profiles with a vault alias.

## Protection and recovery

The vault uses Argon2id with 64 MiB of memory, three iterations and one lane, plus XChaCha20-Poly1305 authenticated encryption. Individually protected items use a separate password and salt. The file limit is 16 MiB. Imported key files must be UTF-8 text up to 1 MiB each.

A numeric PIN is the vault password. A short PIN gives little protection against offline guessing. Use a long unique passphrase for a synced or shared file. Anyone with the master password can open standard entries and see aliases. Separate item passwords protect item contents. Signalmast has no password reset or recovery service.

1. **Back up** after saving. Close Signalmast, wait for synchronization and copy the encrypted vault file to a separate backup location. Back up the catalog separately. Keep the master and item passwords available independently.
2. **Restore** to a new filename. Select it in **Settings**, apply, unlock and check the aliases before replacing an existing copy. Do not overwrite your only working vault.
3. **Resolve a conflict** by keeping both versions. Lock and reopen the latest copy. Compare aliases and reapply missing changes manually. Signalmast does not merge encrypted vault files.
4. **Investigate an unlock error** by checking the path, keyboard layout and sync status. Wrong passwords and altered files can produce the same error. Try a known-good backup.
