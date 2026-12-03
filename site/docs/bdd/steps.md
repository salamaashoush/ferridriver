---
title: Built-in Steps
description: Reference for all 163 built-in declarative Gherkin steps across 18 modules in Ferridriver, backed by the Page and Locator APIs with automatic iframe routing.
---

# Built-in steps (163)

Ferridriver ships **163 built-in declarative steps** organized across 18 modules in [`crates/ferridriver-bdd/src/steps/`](https://github.com/salamaashoush/ferridriver/tree/main/crates/ferridriver-bdd/src/steps). Every step is backed by the Page and Locator APIs (never raw JS evaluation), supports Playwright selector engines (`role=`, `text=`, `label=`, CSS, XPath), and routes automatically through the active iframe context with zero expression ambiguity.

## Quick example

You can write full browser journeys—including network mocking, semantic form actions, assertions, and iframe switching—without writing a single custom step definition:

```gherkin title="tests/features/checkout.feature"
Feature: Checkout and payment

  Scenario: Submit an order with a mocked API response
    Given I mock requests to "**/api/orders" with JSON '{"id":"ord_42"}'
    And I navigate to "https://shop.example.com/checkout"
    When I fill the "Email" field with "ada@example.com"
    And I check "#terms"
    And I click the "Place order" button
    Then the URL should contain "/confirmation"
    And I should see "Order confirmed"
    And a request to "**/api/orders" should have been made

  Scenario: Enter payment details inside a hosted iframe
    Given I navigate to "https://shop.example.com/payment"
    When I switch to frame "payment-iframe"
    And I fill "#card-number" with "4242"
    And I switch to main frame
    Then "#status" should be visible
    And "#status" should contain text "Ready"
```

Run it directly with the CLI:

```bash title="terminal"
ferridriver bdd tests/features/
```

## Inspecting steps in your terminal

List every registered step definition (built-in and custom) with its keyword, Cucumber expression, and source location—without launching a browser:

```bash title="terminal"
ferridriver bdd --list-steps
ferridriver bdd --list-steps --format json
```

Pass `--reporter usage` to `ferridriver bdd` to see step-by-step call counts and durations. From a Rust `bdd_main!()` binary, you can also inspect registered steps programmatically with `StepRegistry::reference()`.

## Steps by module

Counts reflect actual `#[given]`, `#[when]`, `#[then]`, and `#[step]` registrations in the crate.

| Module | Count | Coverage |
| --- | ---: | --- |
| `assertion` | 38 | Text, visibility (`I should see` / `I should not see`), value, attribute, class, state, count, role, accessible name/description, negated title |
| `interaction` | 23 | Click / double-click / right-click, semantic button/link/field actions, fill, clear, type, hover, focus, blur, drag, scroll, select, check, uncheck, tap |
| `network` | 14 | Mock (status/body, JSON, fixture), block, intercept, remove routes, auto-waiting request assertions, fetch and response status/body/header assertions |
| `api` | 11 | API request context: `GET`, `POST` (with optional body), `PUT`, `DELETE`, `PATCH`, plus status, success, body contains/equals, and response header contains assertions |
| `wait` | 10 | Wait for selector, text, visible/hidden, milliseconds/seconds, page load, load state, URL, plus `within N seconds, ...` retry wrapper |
| `storage` | 10 | `localStorage` and `sessionStorage` set, remove, clear, auto-waiting equality assertions, save/load storage state |
| `navigation` | 8 | Navigate, back, forward, reload, positive and negated URL assertions |
| `frame` | 6 | Auto-waiting frame switch by name or URL, return to main frame, frame count/existence, evaluate and assert in active frame |
| `emulation` | 6 | Viewport, user agent, geolocation, color scheme, timezone, locale |
| `window` | 5 | Open, switch, close tabs, tab count, bring tab to front |
| `mouse` | 5 | Click at coordinates, move, wheel up/down, drag between coordinates |
| `dialog` | 5 | Replaceable accept/dismiss handlers, prompt text, dialog message assertions |
| `cookie` | 5 | Add, delete, clear all, auto-waiting cookie existence and value assertions |
| `variable` | 4 | Set variable, store element text or value as a variable, assert variable equality |
| `screenshot` | 4 | Page, full-page, element-scoped screenshot, and ARIA snapshot attached to the report |
| `keyboard` | 4 | Press key, press on selector, type, press with modifier |
| `javascript` | 3 | Evaluate expression, store result, evaluate and assert result |
| `file` | 2 | Attach one file or multiple files to a file input |

:::tip Overriding built-in step expressions
If your custom TypeScript, JavaScript, or Rust steps define an expression that matches a built-in step (such as `I navigate to {string}`), Ferridriver reports an ambiguity error pointing to both definitions. Set `builtinSteps = false` under `[test]` in `ferridriver.toml` to disable the built-in library for your suite. Suites configured via `playwright.config.ts` (or `.mts`, `.js`, `.mjs`) with `defineBddConfig` or `defineBddProject` disable built-in steps automatically.
:::

## Learn more

- [BDD overview](/bdd/overview) — authoring styles and hybrid Rust + TS suites
- [JavaScript & TypeScript API](/bdd/javascript-api) — write custom `playwright-bdd` or `@cucumber/cucumber` steps
- [Running BDD tests](/bdd/running) — CLI flags, `--dry-run`, and reporters
