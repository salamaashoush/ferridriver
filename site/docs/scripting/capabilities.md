---
title: Capabilities
description: Declarative default-deny allow.commands and allow.net capability manifests enforced in Rust for Ferridriver extensions and scripts.
---

# Capabilities

`allow` is a declarative, **default-deny** capability manifest enforced in Rust at the binding boundary. An extension handler cannot escalate beyond the authority declared in its manifest.

```ts title="extensions/git-sha.ts"
import { defineTool } from 'ferridriver';

defineTool({
  name: 'git.sha',
  allow: {
    commands: {
      headSha: 'git -C ${repo} rev-parse HEAD',
      clone: {
        run: ['git', 'clone', '${url}', '${dest}'],
        timeoutMs: 60000,
        env: ['SSH_AUTH_SOCK'],
        cwd: '/tmp',
        output: 'text',
      },
    },
    net: ['api.github.com', '*.github.io'],
  },
  handler: async ({ commands }) => {
    const sha = await commands.run('headSha', { repo: '/srv/app' });
    return { sha: sha.trim() };
  },
});
```

| Field | Default | Meaning |
|-------|---------|---------|
| `commands` | `{}` | Map of command name -> shell string or spec object (`persistent` opt-in). Alias: `exec`. |
| `net` | `[]` | Host allow-list for `ctx.request` and `ctx.fetch`. Empty = unrestricted (backwards-compatible default). |

## `allow.commands` (alias `allow.exec`)

Handlers may execute only the named commands declared in their own `allow.commands` map. Each entry is either a shorthand shell string (`sh -c <string>`) or a spec object.

First-party scripts and BDD steps can declare commands using the same schema in `ferridriver.toml`:

```toml title="ferridriver.toml"
[scripting.allow.commands]
headSha = { run = ["git", "rev-parse", "HEAD"], output = "text" }
```

```ts title="scripts/check-sha.ts"
import { commands } from "ferridriver";

const sha = await commands.run("headSha");
```

Extension tool handlers never inherit `[scripting.allow.commands]` automatically — every tool must declare its own `allow.commands`.

### Spec object fields

| Field | Default | Meaning |
|-------|---------|---------|
| `run` | required | String (`sh -c <string>`) or string array (direct exec without a shell). |
| `timeoutMs` | — | Per-call timeout in milliseconds. Kills the entire process group on expiry. |
| `env` | `[]` | Host environment variable names to forward (otherwise only `PATH` is inherited). |
| `cwd` | — | Working directory for the command. |
| `output` | `"text"` | Stdout parser: `"text"` (trimmed string), `"json"` (parsed JSON; invalid throws), or `"lines"` (array of non-empty trimmed lines). |
| `persistent` | `false` | Run as a long-lived session process (see below). |

### Invocation rules

```ts title="scripts/run-command.ts"
const out = await commands.run("name", { var1: "value1", var2: 42 });
const res = await commands.exec("name", { var1: "value1" }); // { exitCode, success, stdout, stderr }
```

- Calling an undeclared command name throws.
- `commands.run(name, vars?)` parses stdout according to `output` and throws on non-zero exit status, timeout, or output exceeding 8 MiB (killing the whole process group on timeout).
- `commands.exec(name, vars?)` returns `{ exitCode, success, stdout, stderr }` without throwing on a non-zero exit code.
- `${name}` placeholders are substituted strictly: every placeholder must be supplied, and every value must be a string, number, or boolean. Missing keys or object/array values throw.
- **Argv form** (`run: [...]`) passes each value directly as a literal OS argument — shell metacharacters are completely inert. **Shell form** (`run: "..."`) single-quote-escapes each interpolated value. Prefer argv form unless you genuinely need shell pipelines.

:::warning Shell-form trust boundary
A shell-form `run` string is author-supplied code executing with the server process's authority — `$(...)`, `&&`, `|`, and redirections are active, and only `${values}` are escaped.

- **Template** = trusted code you commit; **values** = untrusted data.
- Never write a shell template that re-evaluates an interpolated value (such as `sh -c "${x}"` or `eval ${x}`), as that defeats escaping.
- Prefer argv arrays whenever possible to eliminate the shell entirely.
:::

### Persistent commands (servers & watchers)

Set `persistent: true` for long-running processes such as dev servers, interactive REPLs, or watchers. Their lifetime is tied to the **session**, not a single call:

```ts title="extensions/dev-server.ts"
import { defineTool } from 'ferridriver';

defineTool({
  name: 'app.dev',
  allow: {
    commands: {
      dev: { run: 'npm run dev', persistent: true },
    },
  },
  handler: async ({ commands }) => {
    const proc = commands.start('dev');   // synchronous -> { name, pid }; idempotent if running
    await commands.waitForOutput('dev', 'listening', 10_000);
    const s = commands.status('dev');     // synchronous -> { name, running, pid, exitCode, stdout, stderr }
    await commands.stop('dev');           // SIGKILLs the process group
    return { proc, s };
  },
});
```

Persistent and interactive processes expose the following methods on `commands`:

- **`start(name, vars?)`** (synchronous) — starts a `persistent: true` command and returns `{ name, pid }` (idempotent while running).
- **`open(name, vars?)`** (synchronous) — opens an interactive command session with piped stdio and returns `{ name, pid }`.
- **`write(name, data)`** (async) — writes a string to stdin (`null` closes stdin).
- **`read(name, timeoutMs?)`** (async) — reads the next available stdout chunk (`null` on EOF).
- **`wait(name, timeoutMs?)`** (async) — waits for the process to exit and resolves with its exit code.
- **`waitForOutput(name, text, timeoutMs?)`** (async) — waits until `text` appears in stdout and returns the accumulated output.
- **`status(name)`** (synchronous) — returns `{ name, running, pid, exitCode, stdout, stderr }` with the trailing ~64 KiB of stdout and stderr from a bounded ring buffer.
- **`stop(name)`** (async) — kills the process group.

- Mixing one-shot `run` / `exec` with `persistent: true` (or `start` / `status` / `stop` with one-shot specs) throws.
- Persistent processes survive script-VM rebuilds (timeouts, OOMs, browser relaunches) and stop automatically when the session closes, idles out, or the server exits. Each session supports up to 16 concurrent persistent processes.

## `allow.net`

`allow.net` attenuates outbound HTTP made through the handler's **`ctx.request` and `ctx.fetch`** (`handler: async ({ request, fetch }) => ...`). Both share one Rust HTTP core, so neither can bypass the other. Bare global `fetch` and `request` use the realm's policy (default-open) rather than a tool's attenuated `allow.net` scope, so always destructure `request` or `fetch` from the handler context inside extension tools.

| Configuration | Behavior |
|---------------|----------|
| Empty or omitted | Outbound HTTP is unrestricted (default for backwards compatibility). |
| Non-empty list | `ctx.request` and `ctx.fetch` flip to **default-deny**, allowing only matching hosts. |

Entries match either an **exact host** (`api.acme.com`) or a **leading-wildcard suffix** (`*.acme.com`, which also matches the apex `acme.com`). Any non-matching host throws before any network I/O occurs.

An `allow` that is not of the shape above, such as `net: 'api.acme.com'` instead of a list, refuses the tool when it is registered.

The active policy follows the running handler: nested tool calls and concurrent handlers each receive their own attenuated `request` and `fetch` scoped to their declared `allow.net` list.

### What `allow.net` does not cover

:::warning Scope of `allow.net`
`allow.net` governs runner-side HTTP via `ctx.request` and `ctx.fetch` only. To restrict browser navigations, configure `[browser.policy]` below. Handler contexts do expose `ctx.fs`, and there is no per-tool `allow.fs` capability because filesystem permissions are configured realm-wide via `[scripting.permissions]` in `ferridriver.toml`.
:::

## Browser navigation egress policy (`[browser.policy]`)

Configure `[browser.policy]` (or `[mcp.browser.policy]` for MCP-only overrides) in `ferridriver.toml` to restrict which URLs the browser may navigate to via MCP `navigate` and `page(action = "new")`:

```toml title="ferridriver.toml"
[browser.policy]
allowNavigate = ["example.com", "*.example.com", "api.partner.io:8443"]
denyNavigate = ["admin.example.com"]
blockPrivateNetworks = true
allowSchemes = ["http", "https"]
```

| Field | Default | Meaning |
|-------|---------|---------|
| `allowNavigate` | `[]` | Exact hosts, subdomain wildcards (`*.example.com`), `host:port`, or URL/path globs. Empty allows all non-denied hosts. |
| `denyNavigate` | `[]` | Patterns that are always rejected. Takes precedence over `allowNavigate`. |
| `blockPrivateNetworks` | `false` | Blocks loopback (`127.0.0.0/8`, `::1`), RFC 1918, CGNAT (`100.64.0.0/10`), link-local / cloud metadata (`169.254.0.0/16`, `fe80::/10`), IPv6 ULA (`fc00::/7`), IPv4-mapped IPv6 (`::ffff:0:0/96`), NAT64 (`64:ff9b::/96`), 6to4 (`2002::/16`), and `localhost` / `*.localhost`. Performs async DNS resolution to defend against DNS rebinding. |
| `allowSchemes` | `["http", "https"]` | Permitted URL schemes (`about:blank` is always allowed for initial blank tab creation). |

## Origin-scoped blind secret injection (`[secrets.scoped]` and `secrets.fill`)

To fill credentials into web pages without exposing plaintext values to scripts or LLM context, declare origin-scoped secrets under `[secrets.scoped.<NAME>]`:

```toml title="ferridriver.toml"
[secrets.scoped.APP_PASSWORD]
env = "APP_PASSWORD"
origins = ["https://app.example.com", "https://*.example.com"]
```

Inside `run_script`, the `secrets` global exposes two safe methods:

- **`await secrets.fill(selector, name)`** — verifies that `page.url()` matches one of the secret's `origins`, confirms the target element is not inside a cross-origin iframe (checking the element's owning frame origin as well), and fills the element without returning plaintext.
- **`secrets.list()`** — returns `{ name, origins }[]` metadata only (never secret values).

Every resolved scoped secret value is automatically registered with the output redactor so console logs, errors, and MCP responses never leak plaintext.

## RFC 9421 Web Bot Auth signing (`[webBotAuth]`)

To authenticate automated traffic cryptographically with Ed25519 HTTP Message Signatures (RFC 9421 / Web Bot Auth) without relying on static IP allowlists or shared bypass secrets, configure `[webBotAuth]` in `ferridriver.toml`:

```toml title="ferridriver.toml"
[webBotAuth]
enabled = true
signatureAgent = "https://agent.example.com/.well-known/http-message-signatures-directory"
privateKeyEnv = "WEB_BOT_AUTH_PRIVATE_KEY"
label = "sig1"
tag = "web-bot-auth"
validitySecs = 300
origins = ["https://app.example.com", "https://*.example.com"]
```

| Field | Default | Meaning |
|-------|---------|---------|
| `enabled` | `false` | Enables RFC 9421 signing for matching outbound requests. |
| `signatureAgent` | required | HTTPS URL of the agent's public key directory (`/.well-known/http-message-signatures-directory`), emitted as an RFC 8941 quoted string in `Signature-Agent`. |
| `keyId` | derived | Optional `keyid` override. Defaults to the RFC 7638 SHA-256 JWK thumbprint of the Ed25519 public key. |
| `privateKeyEnv` | — | Environment variable holding a PKCS#8 PEM private key or raw 32-byte base64url Ed25519 seed (mutually exclusive with `privateKeyPath` and `privateKeyPem`). |
| `privateKeyPath` | — | Path to a PKCS#8 PEM private key file. |
| `privateKeyPem` | — | Inline PKCS#8 PEM private key (intended for ephemeral/local tests; redacted from debug output). |
| `label` | `"sig1"` | RFC 9421 signature dictionary label. |
| `tag` | `"web-bot-auth"` | RFC 9421 `tag` parameter. |
| `validitySecs` | `300` | Signature lifetime in seconds (`expires = created + validitySecs`, maximum `3600`). |
| `includeMethod` | `false` | Also cover `"@method"` in the signature base alongside `"@authority"` and `"signature-agent"`. |
| `includePath` | `false` | Also cover `"@path"` in the signature base. |
| `origins` | `[]` | Allowlisted RFC 6454 origin patterns. Empty signs nothing (fail-closed). |

Outbound `HttpClient` requests receive fresh `Signature-Agent`, `Signature-Input`, and `Signature` headers only when the request origin matches `origins`. Non-allowlisted third-party origins never receive signatures, and cross-origin redirects off the allowlist strip all signature headers before following the redirect.

## Auditing loaded capabilities

Call the built-in `ferridriver_extensions` MCP tool with `{ "include_schema": true }` to inspect every loaded extension, its tools, `exposeAsTool` (`exposeAsMcpTool`) flags, timeouts, declared `allow.commands` / `allow.net` manifests, load errors, and operator policy warnings before deploying a server.
