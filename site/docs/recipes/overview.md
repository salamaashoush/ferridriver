---
title: Recipes
description: Copy-paste browser automation patterns for auth state, network mocking, file uploads and downloads, cookies, multi-tab flows, mobile emulation, traces, audits and performance, clock/TOTP/WebAuthn, and GitHub Actions CI.
---

# Recipes

Practical, copy-paste patterns lifted from real Ferridriver suites. Every pattern is shown side by side in **Rust** and **TypeScript**.

| Recipe | What it covers |
|--------|----------------|
| [Login and saved auth state](/recipes/login-and-auth-state) | Sign in once, save `storageState`, reuse across tests and roles |
| [Network mocking](/recipes/network-mocking) | `route()` to fulfill, abort, or modify requests; HAR replay and recording |
| [File upload and download](/recipes/file-upload-download) | `setInputFiles`, in-memory payloads, race-free downloads, file choosers |
| [Cookies and storage](/recipes/cookies-and-storage) | `addCookies`, `storageState`, `localStorage`, and `sessionStorage` init scripts |
| [Multiple tabs and windows](/recipes/multiple-tabs) | Opening tabs, handling popups with `expect_popup` / `waitForEvent('popup')`, OAuth flows |
| [Mobile emulation](/recipes/mobile-emulation) | Device descriptors, touch, geolocation, timezone, locale, dark mode, real Android/iOS pointers |
| [Screenshots and traces](/recipes/screenshots-and-traces) | Page and element captures, masking, visual & ARIA snapshots, traces, video |
| [Audits, performance, accessibility, and heap diffing](/recipes/audits-and-performance) | Lighthouse page quality audits, 19 DevTools performance insights + Lantern, axe-core 4.12.1, V8 heap leak diffing, throttling, 3P dev tools, Markdown/AI snapshots |
| [Clock mocking, TOTP 2FA, and virtual WebAuthn passkeys](/recipes/clock-totp-webauthn) | Deterministic `page.clock`, built-in RFC 6238 `totp()` / `Totp`, virtual P-256 passkeys via `context.credentials` and `storageState` |
| [CI on GitHub Actions](/recipes/ci-github-actions) | Prebuilt binary installs, sharded runs, blob report merging, JUnit, and failure artifacts |

:::info Runtime compatibility
- **Rust** snippets assume a `#[ferritest]` harness (`ferridriver_test::prelude::*`) unless noted.
- **TypeScript** snippets work with both **`@ferridriver/test`** (the native `ferridriver test` runner — no Node.js required) and **`@ferridriver/node`** (Node.js or Bun via NAPI-RS). Browser calls are identical; only the test harness wrapper differs.
:::
