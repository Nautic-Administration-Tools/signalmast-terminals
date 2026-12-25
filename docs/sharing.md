# Storage and sharing

[Home](../README.md) · [Vault and recovery](vault.md) · [CLI reference](cli.md)

## Choose where files live

| File | Contents | Who needs it |
|---|---|---|
| `workspace.json` | Optional recovery fingerprints and local shell markers | Local desktop only |
| `appearance.json` | Local password saving preferences, theme, toolbar and terminal font defaults | Local desktop only |
| `access.json` | The access key of a shared list, encrypted by Windows for your account | Local desktop only. Never copy it |
| `signalmast.json` | Local pointers named `source` and `vault` | Each installation. Created when settings are saved |
| `sessions.json` | Plaintext JSON array of profiles, including hostnames, usernames, key paths and login aliases | Individual user or team |
| `personal.vault` | Encrypted credentials and keys | Usually one per user |

By default these files are beside the executable. Open **Settings → Storage and sharing** to select a local catalog file or URL and an absolute vault path. **Apply** selects the new locations. It does not move data. A missing local catalog starts empty. A missing vault opens the creation form. Create parent folders first.

For a OneDrive move, close Signalmast, copy the files, wait for sync and select the new paths on each machine. Use locally available files. Keep `signalmast.json` local because paths vary between computers. For a shared tree, put only the catalog in the team folder. A shared encrypted vault is possible if users share its master password. Limit file editing to one person at a time. Sync conflicts across machines cannot be reliably detected by local file checks.

The GUI checks for catalog changes about every 15 minutes when no editing dialog is open. **Refresh** reloads immediately. The CLI reads the catalog for each operation. Vault changes require locking and reopening. Refresh does not change established connections.

## Use a shared list

A team can work with one session list on a server. Everybody sees the same folders and sessions, and a change reaches the others at their next refresh. Passwords and keys stay in the vault of each person.

1. Get the address and your own access key from whoever runs the server.
2. Choose **Tools → Shared sessions**, enter both and choose **Connect**.
3. The status bar shows **Shared list**. Work with the sessions as before.

If the shared list is empty, Signalmast offers to copy the sessions of your own list to it. Everybody with access then sees their names, addresses and user names. **Use my own list…** goes back to the list you had, and this computer forgets the access key.

| Role | Can do |
|---|---|
| Can view (`read`) | See and open sessions |
| Can edit (`edit`) | Also change them, and see and restore earlier versions |
| Admin (`admin`) | Also give and take away access |

**History** shows who changed what and when. Point at a change to see the names of the sessions. **Restore…** brings back an earlier version for everybody, and the versions after it stay in the history. The server keeps the last 100 versions, 256 MB at most.

![People with access](../screenshots/windows-people.png)

**People** is for admins. Enter a name and a role, choose **Give access** and send the invitation in a safe way. Signalmast shows the key once. **New key…** replaces a lost key and stops the old one at once. Use one key for each person or computer, so that you can take one away without the others noticing. Someone who loses access still knows the sessions they saw.

On Windows the key is kept in `access.json`, encrypted for your Windows account. A copy of the folder on another computer asks for the key again. On other systems, set `SIGNALMAST_TOKEN` before you start Signalmast. The key goes only to the server it belongs to.

## Saving to an HTTP catalog

The desktop app shows an edit at once and saves it in the background. If someone else saved first, Signalmast puts your edit on their newer list. If you both changed the same session, a bar offers **Keep both** or **Discard my changes**. **Keep both** adds yours as an extra session. After other failures the bar offers **Try again**. Closing Signalmast while edits are not on the server asks first.

## Configure a process

Environment variables override saved locations at startup. A running desktop app does not inherit changes made in a different terminal.

| Variable | Used by | Value |
|---|---|---|
| `SIGNALMAST_SOURCE` | Desktop and CLI | Absolute catalog path or direct HTTP(S) URL |
| `SIGNALMAST_VAULT` | Desktop and CLI | Absolute encrypted file path |
| `SIGNALMAST_TOKEN` | Clients | Access key, instead of the one from **Shared sessions** |
| `SIGNALMAST_TOKEN` | Standalone server | Optional key with every right, at least 32 bytes |
| `SIGNALMAST_TOKEN_FILE` | Standalone server | File with that key, for example a Docker or Kubernetes secret |
| `SIGNALMAST_CATALOG` | Standalone server | Path of the list, if it is not an argument. Default `sessions.json` |
| `SIGNALMAST_HISTORY` | Standalone server | Number of earlier versions to keep. Default 100, and 0 for none |
| `SIGNALMAST_BIND` | Standalone server | Bind address and port, default `127.0.0.1:8787` |

For persistent locations, use **Settings** or `signalmast-cli configure SOURCE VAULT`. The client checks the selected catalog before saving. Keep tokens out of settings, URLs, profiles and version control. The client sends its configured token to the selected catalog URL. Only configure a trusted endpoint. Restart clients after rotating the token.

## Run the server on a computer

`signalmast-share` serves one list. It creates an empty one if the file is absent. Use a folder of its own, separate from vaults. Give yourself access first. The command prints your access key once.

```powershell
$env:SIGNALMAST_CATALOG = 'C:\SignalmastData\sessions.json'
.\signalmast-share.exe people add "Alex" admin
.\signalmast-share.exe
```

Connect with the address `http://127.0.0.1:8787` and that key. Stop the server with Ctrl+C. You can run the `people` commands while the server runs. They work at once:

| Command | Behavior |
|---|---|
| `people list` | Show names and roles |
| `people add NAME ROLE` | Give access with the role `read`, `edit` or `admin`, and print the key |
| `people role NAME ROLE` | Change a role |
| `people key NAME` | Replace a key |
| `people remove NAME` | Take access away |
| `health` | Exit with 0 if the server on this computer works |

Do not open the file of a running server with a Signalmast of another Windows account on that computer. Their locks do not see each other, and one could overwrite the other. Connect to the server instead.

Three things are beside the list: `sessions.people.json` with names, roles and a hash of each key, `sessions.people.lock`, and the folder `sessions.history` with earlier versions. Back up the whole folder.

## Run it in Docker with HTTPS

You need the source tree, Docker with Compose, and a name for the server that your team can reach. The folder [deploy](../deploy/compose.yaml) has the files. Caddy handles HTTPS.

```bash
cd deploy
echo "SIGNALMAST_DOMAIN=sessions.example.org" > .env
docker compose up -d --build
docker compose exec signalmast-share /signalmast-share people add "Alex" admin
```

Connect with `https://sessions.example.org` and the key that the last command prints. Caddy gets a certificate by itself when the name is reachable from the internet on ports 80 and 443. For a name inside your network, see the comments in [Caddyfile](../deploy/Caddyfile).

To use only the server, without HTTPS and only from the same computer:

```bash
docker build -t signalmast-share:0.16 .
docker run -d --name signalmast-share -p 127.0.0.1:8787:8787 -v signalmast-data:/data signalmast-share:0.16
docker exec signalmast-share /signalmast-share people add "Alex" admin
```

The container runs as UID and GID 10001 with a read-only system and keeps everything in `/data`. To start with existing sessions, connect, and copy them with the button that Signalmast offers for an empty list. Never mount a vault or the whole app folder. Make a backup with `docker cp signalmast-share:/data ./signalmast-backup` while the container is stopped.

To update, get the new source and run `docker compose up -d --build` again. The volume keeps the data.

## Run it in Kubernetes

Build the image, push it to your registry, and change the image, host name, TLS secret and ingress class in [kubernetes.yaml](../deploy/kubernetes.yaml).

```bash
kubectl create namespace signalmast
kubectl apply -n signalmast -f deploy/kubernetes.yaml
kubectl exec -n signalmast deploy/signalmast-share -- /signalmast-share people add "Alex" admin
```

It runs one pod with a volume of its own. Do not raise the number of replicas: each list needs exactly one server. The ingress needs a TLS secret, for example from cert-manager.

GitHub builds the image on Linux and tests it with the command line client after every change. The Compose, Caddy and Kubernetes files were not run yet.

## Update a server from before 0.13

The old `SIGNALMAST_TOKEN` keeps working and now has every right, also to manage people. Start the new server with the same token and data, add every person with a key of their own, and then give the token to nobody else or remove it. The image takes the path of the list from `SIGNALMAST_CATALOG` instead of from its start command.

Older clients can use the server with `SIGNALMAST_TOKEN` set to a personal key. They do not know roles, so a viewer sees an error only when saving.

## Other reverse proxies

The server speaks HTTP, so put a reverse proxy with HTTPS in front of it for other computers. Forward `/sessions.json`, `/me`, `/history`, `/history/…` and `/people`. Allow GET, PUT and POST, keep the headers Authorization, ETag, If-Match and Harbor-Role, turn caching off and allow requests of 8 MiB. Clients refuse to send a key over plain HTTP, except to the same computer. They accept certificates of public authorities and those that the computer trusts, such as the one of your company. They do not follow redirects and give up after eight seconds. Keep credentials, query strings and fragments out of the address.

## What a shared session may do

Review shared destinations before connecting. The desktop app asks once before a session from an HTTP or HTTPS catalog gives its server SSH agent forwarding, X11 access, a Windows sign-in through a network folder, or RDP drives, printers, smart cards, microphone or ports. It also asks before it uses a custom S3 endpoint without a chosen login, and before it opens a plugin session. It asks again when the session changes. It does not ask for a catalog in a shared folder such as OneDrive, and the CLI does not ask.

## HTTP contract and troubleshooting

Send the access key as `Authorization: Bearer KEY`. An authenticated GET of `/sessions.json` returns the JSON array and a quoted ETag. To edit, send the complete updated array in a PUT with `If-Match` set to that exact ETag. The response includes the new array and ETag. The server checks that the body is an array of objects. Use the CLI to catch profile field errors before writing. Clients treat a catalog without an ETag as read-only.

| Request | Role | Answer |
|---|---|---|
| `GET /health` | None | 200 if the list can be read. No content |
| `GET /me` | read | `name`, `role` and `version` |
| `GET /sessions.json` | read | The list. `Harbor-Role` holds the role |
| `PUT /sessions.json` | edit | The saved list |
| `GET /history` | edit | Versions, newest first, with `id`, `time`, `by` and counts |
| `GET /history/ID` | edit | The list of that version |
| `GET /people` | admin | `name`, `role`, `added` and `seen` |
| `POST /people` | admin | `{"action":"add","name":"Sam","role":"read"}` returns `{"key":"…"}`. Other actions are `role`, `key` and `remove` |


| Symptom | Action |
|---|---|
| Empty list after switching | Check `signalmast-cli config`, the absolute path and the mounted volume |
| 400 | Supply a JSON array of objects, at most 8 MiB |
| 401 | The access key is wrong or was replaced. Ask an admin for a new one, and check that the proxy forwards Authorization |
| 403 | Your role does not allow this |
| 404 or 405 | Check the address, and that the proxy forwards every path above |
| 412 or “Catalog changed” | CLI: read again and reapply your change. Desktop: see saving above |
| Read-only or save failure | Check ETag forwarding and write access to the parent directory |
| 503 | Another program holds the catalog file. Try again |
| Timeout or TLS error | Check the final URL, proxy, trusted certificate and reachability. The client keeps its current tree after a failed background refresh |
