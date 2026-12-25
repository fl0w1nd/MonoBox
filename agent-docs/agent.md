# MonoBox Agent Guide

MonoBox is a desktop client that runs a sing-box core on the user's computer.

```
selected profile + overrides  →  runtime configuration  →  core
```

- A **profile** is a sing-box configuration file. MonoBox keeps several, and one is selected.
- **Overrides** belong to MonoBox's settings: ports, LAN access, the core API, TUN, the DNS cache, the cache file, unified delay, the Clash API and the DNS query log. They win over the profile and never modify it. An optional override that is not set (`null`, an empty list or an empty text in `/settings`) leaves the field to the profile, or to the core's default. If a profile field seems to have no effect, compare `/config/source` with `/config/runtime`.
- Two **switches**, system proxy and TUN, decide whether the core runs: it runs while either is on.

## Using the API

The user provides the base URL and access key. Paths are relative to the base URL, and every request carries `Authorization: Bearer <key>`.

- `/snapshot` is the overview to start with.
- `/openapi.json` describes every endpoint: parameters, bodies, responses, errors and the access it needs. Look up what you need instead of reading it whole:

  ```bash
  curl -s -H "Authorization: Bearer $KEY" "$BASE/openapi.json" -o openapi.json
  jq '.paths | map_values(map_values(.summary))' openapi.json
  jq '.paths["/settings"].patch, .components.schemas.SettingsEdit' openapi.json
  ```

- `/docs`, `/docs/search` and `/schema.json` cover the sing-box configuration. This core is an enhanced sing-box, so its options can differ from the official ones.

Access defaults to `read_only`, which allows reads, validation, diagnostics and delay tests. `GET /capabilities` reports the current mode in `access`. If a change returns `403 forbidden`, tell the user it requires Full Control (`full`) in MonoBox’s Agent settings.

Data is not redacted: it includes node credentials, subscription URLs and visited domains.

## What changes do

- Changing the selected profile, or selecting another, restarts a running core and drops its connections.
- Requests return once a start is accepted. `/status` shows the outcome, and each launch has a new `invocation_id`.
- A failed start is not rolled back: the core is stopped, both switches are off, and traffic no longer goes through MonoBox. Your own connection may depend on it.
- Overrides cannot change while the core runs, except the proxy's `allow_lan`, which restarts it.
- Selecting a node or mode acts on the running core and leaves the configuration alone.
- `/config/check` tells whether a configuration is valid, not whether it will start: a port may be taken, or a rule set may fail to download.

## Profiles

- When only editing configuration files, prefer working on a copy.
- A remote profile is replaced by every update and cannot be edited. Prefer fixing it at the source; for local customization, duplicate it into an independent local profile.
- Deleting a profile is permanent. A backup contains credentials in plain text, and only the user can restore it.
