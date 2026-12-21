# Shadow deploy files (P68)

Two Deployments, one image (`scryer-shadow`), nothing real is ever written:

| File | What |
| --- | --- |
| `scryer-shadow.yaml` | Pod with `shadowfs` (privileged, read-only NFS, FUSE at `/shadow`) and our unmodified Scryer (HTTPS only through the gateway's egress proxy). Service `scryer-shadow` (7070 events, 8080 API). |
| `gateway.yaml` | Recording gateway, egress proxy, collectors and the daily report. No media volumes. Service `scryer-shadow-gateway` (8080 API proxies and report, 3128 egress proxy). |
| `networkpolicy.yaml` | Scryer pod: the gateway (8080, 3128) and DNS only. Gateway pod: the stack services, the Scryer pod, DNS, 443. Only Scryer may call the gateway. |

Safety layers (each alone should stop a real write): the NFS volume is `readOnly` and only the
`shadowfs` container mounts it; shadowfs never opens a lower file for writing; the gateway
forwards an allowlist of GETs and records everything else; Scryer holds no stack key, only the
gateway token and its own read-only metadata keys (TMDB, TVDB); Scryer's qBittorrent category is its own and the proxy hides every other
torrent; Scryer's HTTPS leaves only through the egress proxy; the NetworkPolicy.
`tests/e2e_ro.sh` proves the first two on every push.

## Placeholders

`${...}` values are filled by `envsubst` and never committed:

- `SHADOW_TAG` (image tag = commit sha of `ghcr.io/<owner>/scryer-shadow`), `SCRYER_TAG` (our fork's Scryer
  image, `own-<sha>` with the 9-character `git rev-parse --short=9 HEAD` of an own/main commit the
  `own-image` workflow built; `own-latest` exists too, but pin a sha so a report names the code it ran).
- `NODE_NAME`: the node (`kubernetes.io/hostname`) that reaches the NFS export and qBittorrent.
- `NFS_SERVER`, `NFS_PATH`: the export that holds library and downloads (mounted read-only at `/media`).
- `QBIT_URL`, `PROWLARR_URL`, `PLEX_URL`, `SONARR_URL`, `RADARR_URL`, `BAZARR_URL`, `MAINTAINERR_URL`, `SEERR_URL`: in-cluster Service URLs.
- `QBIT_DOWNLOADS`: qBittorrent's own default save path (`save_path` from `GET /api/v2/app/preferences`); the gateway rewrites paths under it to `/shadow/torrent/downloads`. It is not necessarily `/downloads`: the arrs may see the same folder elsewhere.
- `BAZARR_TZ_SECS`: east offset in seconds of Bazarr's container TZ (its history has no zone), e.g. `3600` for UTC+1. It changes with DST, update it twice a year.
- `PLEX_TV_ROOT`, `PLEX_MOVIES_ROOT`: the library roots as Plex spells them (from `GET /library/sections`).
- `APP_LABEL_KEY` and `QBIT_APP`, `PROWLARR_APP`, `SONARR_APP`, `RADARR_APP`, `BAZARR_APP`, `MAINTAINERR_APP`, `SEERR_APP`, `PLEX_APP`: the pod label key and value of each stack pod.
- `PLEX_NAMESPACE`: the namespace of the Plex pod (the multimedia namespace if Plex lives there too).
- `DB_HOST`, `DB_NAME`, `DB_USER`: Scryer's Postgres (D153): the CloudNativePG `-rw` Service, a database and a role of its own; `DB_NAMESPACE`, `DB_CLUSTER`: that cluster's namespace and `cnpg.io/cluster` label, for the egress rule. Before the first start, as the cluster superuser: `CREATE ROLE <user> LOGIN PASSWORD '...'`, `CREATE DATABASE <db> OWNER <user>`, `CREATE SCHEMA scryer AUTHORIZATION <user>` in it, `ALTER ROLE <user> IN DATABASE <db> SET search_path = scryer` (CNPG puts `pg_stat_statements` in `public`, which Scryer reads as an old install, P110). Password in Secret `scryer-shadow-db`, key `SCRYER_DB_PASSWORD`. To move an existing SQLite shadow: `createBackup`, switch, then restore it in setup mode (`startInspectRestoreBundle` / `startApplyRestoreBundle` with the setup code from the log).

Credentials: Secret `scryer-shadow-keys` with `SHADOW_QBIT_USER`, `SHADOW_QBIT_PASS`,
`SHADOW_PROWLARR_KEY`, `SHADOW_PLEX_TOKEN`, `SHADOW_SONARR_KEY`, `SHADOW_RADARR_KEY`,
`SHADOW_BAZARR_KEY`, `SHADOW_MAINTAINERR_KEY`, `SHADOW_SEERR_KEY`, `SHADOW_SCRYER_KEY`, and
`SHADOW_EVENTS_TOKEN` (random, `openssl rand -hex 32`: shadowfs `/events` wants it as a bearer
token, the gateway's collector sends it; the scryer container never gets it), and
`SHADOW_GATEWAY_TOKEN` (random, `openssl rand -hex 32`: every gateway route but `/healthz`
wants it; Scryer's only stack credential), and Scryer's own metadata keys for the direct
metadata adapter (P74): `SCRYER_TMDB_READ_TOKEN` (TMDB v4 read access token, required),
`SCRYER_TVDB_API_KEY` (required: the shadow pins the TVDB series source) and, only if the
TVDB key is a user-supported one, `SCRYER_TVDB_PIN` (optional).
Create it by hand (`kubectl create secret generic scryer-shadow-keys --from-literal=...`).

Egress proxy (`gateway --proxy-listen`, `gateway::proxy`): Scryer's `HTTPS_PROXY`, a CONNECT
with the gateway token as password. `plex.tv`, `discover.provider.plex.tv` and `rss.plex.tv`
are terminated with a leaf signed by a CA Scryer alone trusts: the token Scryer holds as its
Plex token is swapped for the real one on the watchlist and `users/account.json` reads (the
list plugin's account check and media server signals' owner id), the RSS feed gets none, the
PIN link is answered with the gateway token, and everything else is recorded and answered
locally. Other `*.plex.tv` and `*.plex.direct` names, IP literals and ports other than 443 are
refused. Only the names `--proxy-allow` lists (and their subdomains) are tunnelled, and only
if every address they resolve to is public; anything else is refused and recorded (`egress
not_listed`). Never list a name of your own: a public name for the stack (hairpin ingress, a
tunnel's edge) would reach it from an in-cluster address, past the arrs' "disabled for local
addresses" and qBittorrent's subnet whitelist.

Never use "Sign in with Plex" in the shadow's web UI (login page, profile, media server
settings): that flow runs in your browser against plex.tv and hands Scryer the real Plex
token. Type the gateway token wherever Scryer asks for a Plex token; the list account's PIN
link is fine, it runs in Scryer and the gateway answers it.

The CA key stays off the cluster:

```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout ca.key -out ca.crt \
  -days 3650 -subj "/CN=scryer-shadow egress CA" \
  -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign,cRLSign
openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout tls.key -out tls.csr -subj /CN=plex.tv
printf 'subjectAltName=DNS:plex.tv,DNS:discover.provider.plex.tv,DNS:rss.plex.tv\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n' > leaf.ext
openssl x509 -req -in tls.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 825 -out tls.crt -extfile leaf.ext
kubectl create secret tls scryer-shadow-egress-tls --cert=tls.crt --key=tls.key
kubectl create configmap scryer-shadow-egress-ca --from-file=ca.crt
```

The `trust` init container writes the system roots plus `ca.crt` to `/trust/ca.pem`, Scryer's
`SSL_CERT_FILE`. (`gateway::proxy` tests run these same commands.)

The first CI push creates the `scryer-shadow` package private on ghcr.io, and the first `own-image` run the `scryer` package: set each one's visibility to public once (package settings), or the pods end in `ImagePullBackOff`. The gateway pod is pinned to `amd64` (the image is single-arch); the shadow pod to the `nodeSelector` node. After changing the Secret, run `kubectl rollout restart deploy/scryer-shadow-gateway` (and `deploy/scryer-shadow` for the metadata keys): env from a Secret is not reloaded.

Also check: `PUID`/`PGID` in `scryer-shadow.yaml` equal the owner of the library files.
`SCRYER_BACKGROUND_ACQUISITION` is `"true"`: grabs stop at the gateway (recorded, never sent to qBittorrent). For a first run that only scans, set it `"false"` until the first report.

Gateway auth: Scryer presents `SHADOW_GATEWAY_TOKEN` wherever it would hold the upstream's
key: the arr and Prowlarr API key (`X-Api-Key` / `apikey`), the Plex token (`X-Plex-Token`),
the qBittorrent password (the login earns a session cookie) or API key (bearer). The gateway
compares it in constant time, strips it and injects the real key. `/report` takes it as a
bearer token or as the HTTP basic password (any user name). Credential fields in proxied
config answers are masked `********`, and an answer still carrying a real key is replaced by
a 502 and recorded (`secret_leak`). Only the reads Scryer makes are proxied.

Bootstrap: Scryer's SourceImport reads Sonarr and Radarr through the gateway
(`http://scryer-shadow-gateway:8080/sonarr`, `/radarr`, Prowlarr at `/prowlarr`) with the gateway
token as API key: the gateway forwards only the import's GETs and injects the real key, so
Scryer never holds one and its NetworkPolicy never needs widening.

## Check and apply

```sh
# client-side only, sends nothing to a cluster
kubectl apply --dry-run=client --validate=false -f shadow/deploy/
# render and apply (exports for every placeholder above first)
for f in networkpolicy gateway scryer-shadow; do envsubst < shadow/deploy/$f.yaml | kubectl apply -f -; done
```

Every placeholder must be exported (an unset one renders empty and the object is invalid). Apply the NetworkPolicy first. The report is read with
`kubectl port-forward svc/scryer-shadow-gateway 8080` at `/report` (basic auth, the gateway
token as password).
