# MonoBox Agent Guide

MonoBox is a desktop client that runs a sing-box core on the user's computer.

```
selected profile + overrides  →  runtime configuration  →  core
```

- A **profile** is a sing-box configuration file. MonoBox keeps several, and one is selected.
- **Overrides** belong to MonoBox's settings: ports, LAN access, the core API, TUN and the DNS query log. They win over the profile and never modify it. If a profile field seems to have no effect, compare `/config/source` with `/config/runtime`.
- Two **switches**, system proxy and TUN, decide whether the core runs: it runs while either is on.

Changing the selected profile, or selecting another, restarts a running core and drops its connections. Requests return once a start is accepted; `/status` shows the outcome, and each launch has a new `invocation_id`. A failed start is not rolled back: the core is stopped, both switches are off, and traffic no longer goes through MonoBox. Your own connection may depend on it.

Selecting a node or mode acts on the running core and leaves the configuration alone.

## Access

The user provides the base URL and access key. Paths below are relative to the base URL, and every request carries `Authorization: Bearer <key>`. Start with `GET /snapshot`.

Access is `read_only` or `full`, as reported by `/capabilities`. Reading, checking, diagnosing and delay tests work with both; everything under [Change](#change) needs `full`.

Data is not redacted: it includes node credentials, subscription URLs and visited domains.

## Read

| `GET` | |
|---|---|
| `/snapshot` | Overview: state, problems, traffic, groups, recent errors |
| `/status` | Core state, and why the last start failed |
| `/traffic`, `/outbounds`, `/groups`, `/mode`, `/providers` | Live data of the core |
| `/connections` | Filter by `domain`, `process`, `inbound`, `outbound`, `destination`, `network`, `state` |
| `/logs`, `/logs/startup` | Filter by `level`, `keyword`; continue with `after` |
| `/dns/queries` | Recorded DNS queries, if the DNS query log is enabled; filter by `search`, `status` and others, continue with `before` |
| `/profiles`, `/profiles/{id}/content` | Profiles and their text |
| `/config/source`, `/config/runtime` | The profile text the running core started from, and what it actually runs |
| `/settings`, `/system-proxy` | Switches and overrides; system proxy state |
| `/info`, `/capabilities` | Versions; access |

Groups, providers, connections and profiles can also be read one at a time, as in `/groups/{tag}`. Tags are percent-encoded.

## Check and diagnose

| `POST` | |
|---|---|
| `/config/check` | Check configuration text, as written and with overrides. The answer is in `valid`, not the status code |
| `/diagnostics/network` | Check gateway, DNS, direct and proxied access; takes up to about 20 seconds |
| `/diagnostics/dns` | Resolve `{ "domain", "query_type" }` through the running core |
| `/outbounds/{tag}/test`, `/groups/actions/test`, `/providers/{tag}/test` | Start delay tests; results appear in the live data |

## Change

| | |
|---|---|
| `POST /profiles` | Create: `{ "name", "remote": { "url" } }`; local without `remote` |
| `PATCH`, `DELETE /profiles/{id}` | Edit name and remote settings; delete permanently |
| `PUT /profiles/{id}/content` | Save raw text (`curl --data-binary`) |
| `POST /profiles/{id}/duplicate`, `/select`, `/update` | Copy; select; download again |
| `PATCH /settings` | Send only the fields to change, shaped like `GET /settings` |
| `PUT /core/switches` | `{ "system_proxy", "tun" }`; both off stops the core |
| `POST /core/restart` | Restart |
| `PUT /groups/{tag}/selection`, `PUT /mode` | `{ "selected" }`; `{ "current" }` |
| `POST /providers/{tag}/update` | Update a provider's nodes |
| `DELETE /connections/{id}`, `POST /connections/actions/close-all` | Close connections |
| `POST /logs/actions/clear`, `DELETE /dns/cache` | Clear logs or DNS cache |
| `POST /backups` | `{ "settings", "profiles" }`; saves a zip with plain-text credentials to Downloads, which only the user can restore |

- When only editing configuration files, prefer working on a copy.
- A remote profile is replaced by every update and cannot be edited. Prefer fixing it at the source; for local customization, duplicate it into an independent local profile.
- Overrides cannot change while the core runs, except the proxy's `allow_lan`, which restarts it.
- A configuration that passes the check can still fail to start, for example when a port is taken or a rule set cannot be downloaded.

## sing-box documentation

This core is an enhanced sing-box, so its options can differ from the official ones. `/docs` lists the bundled documents, `/docs/search?q=` searches them, `/docs/{path}` returns one, and `/schema.json` is the configuration schema.

## Errors

Errors are `{ "error": { "code", "message" } }`. For an unknown parameter or value, the message lists the accepted ones.
