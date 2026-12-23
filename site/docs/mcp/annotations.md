---
title: Visual annotations
description: Pin elements on a live page and hand them to a coding agent with their source, styles, and screenshots.
---

# Visual annotations

A person clicks what is wrong on the page, types a note, and sends the pins as a batch. The agent receives each note with the element's selector, component source location, styles, and an annotated screenshot. It can ask about a pin, say what it changed, and check whether its edit changed what was pinned. The person answers on the same pin.

It works the same in Chromium, Firefox, WebKit, and Ladybird. Some details only Chromium's protocol tells: the source of event handlers and CSS rules, design tokens, and what is inside a closed shadow root. In other browsers a pin comes without them, and a menu open under the pointer closes when the page is frozen. Safari itself blocks clicks by hand while it is automated, so use `webkit` for its engine. Lightpanda draws nothing and cannot be annotated.

## Annotate a page

```sh
ferridriver annotate http://localhost:3000
ferridriver annotate --browser firefox http://localhost:3000
```

This opens a browser window with the annotation dock and announces it, so a `ferridriver mcp` server on the same machine finds it. Servers can attach only to a Chromium window; from another browser they get what was sent, but cannot drive it. Tabs opened from the page get the dock too. Batches and screenshots are saved under `.ferridriver/artifacts` (`--output-dir` changes that).

A server started after the window, in the same directory, still gets what was sent, and takes over the pins that were not.

An agent can also open the window itself, by calling `annotate` with `action: "collect"` and a `url`.

| Input | Effect |
| --- | --- |
| Click | Pin an element |
| `Cmd`+click on macOS, `Ctrl`+click elsewhere | Add an element to the open note, or take it out again |
| `Shift`+drag, or `R` then drag | Pin a region |
| `D` then draw, `Enter` to finish | Pin a freehand drawing |
| Arrow keys, then `Enter` | Pick and pin an element without a pointer |
| `Alt`+`Up` / `Alt`+`Down` | Move the open pin to the parent or child element |
| `Enter` | Save the note (`Shift`+`Enter` for a new line) |
| `Ctrl`+`Enter` or `Cmd`+`Enter` | Send all pins |
| Hold `Alt`, or `I` | Use the page itself, for example to open a menu before pinning in it |
| `F` | Freeze or unfreeze the page |
| `H` | Hide or show the pins |
| `Alt`+`Shift`+`A` | Minimize or restore the dock |
| `?` | List the shortcuts |

**Adjust live** in a note changes the element's text, color, size, or spacing on the page. The agent gets each change as a property with its value before and after, and a screenshot of the result. The page itself goes back to how it was when the pins are sent.

**Freezing** stops timers, animations, and videos, and keeps a menu that is open under the pointer open, so that it can be pinned.

Unsent pins stay when the page navigates or reloads. Pins in iframes and on earlier pages are listed in the dock and sent together. One page holds up to 64 unsent pins.

Input a script or an agent sends goes to the page, not to the dock, so both can work in the same window.

## The `annotate` tool

| Action | Effect |
| --- | --- |
| `collect` | Ask for a batch and wait for it. Returns a waiting batch at once. |
| `enable` | Show the dock and let batches queue. Calling it again keeps the pins. |
| `disable` | Remove the dock and its unsent pins. |
| `verify` | Compare the pinned elements with the page as it is now. |
| `reply` | Tell the person something about a pin (`pin`, `message`). |
| `ask` | Ask about a pin and wait for the answer. |
| `resolve` | Say what was changed and settle the pin. |
| `decline` | Say why not and settle the pin. |
| `clear` | Dismiss one batch (`batch_id`) or all of them. |

`collect` waits `timeout_ms` (5000 to 300000, default 120000). If it runs out while pins are unsent, the dock stays open and the batch is queued once the person sends it. It also returns when a person writes on a pin that was sent earlier. Writing on a settled pin opens it again.

`pin` is the number shown on the page or the pin's id, in the latest batch unless `batch_id` names another.

Batches, conversations, and unsent pins survive a restart of the server for seven days. A server that serves several tenants does not save them.

Read queued batches with `inspect(type: "annotations")` or the `browser://session/{session}/annotations` resource. A batch goes from `pending` to `acknowledged` when an agent takes it, and to `verified` when a verification passes.

### What `verify` reports

| Status | Meaning |
| --- | --- |
| `verified` | The element changed and nothing about it got worse. |
| `unchanged` | Nothing about it changed. |
| `incomplete` | Something changed, but a tried edit is not made, or an element that should be gone is still there. |
| `regressed` | It now overflows, is clipped, has no size, or lost contrast. |
| `removed` | It is no longer on the page. Passes when the note asked for that. |
| `ambiguous` | It cannot be told apart from other elements. |
| `other_page` | It was pinned on another page and was not checked. |

### Waiting from a shell

```sh
ferridriver annotate wait
```

Blocks until the next batch and prints it. Each run returns the next batch no earlier run has returned. `--after N` starts from a sequence number instead, `--json` prints the raw batch, and `--mcp-url` waits on a remote MCP server.

## Remote viewers

`ferridriver mcp --transport http --annotate-mode remote --annotate-token TOKEN` lets another application show the page and place the pins. It works headless and under `--sandbox strict`, and draws nothing on the page.

Requests carry `Authorization: Bearer TOKEN`, which is separate from the MCP token. Each accepts an optional `session`, and an optional `page`: the target id of the tab to act on instead of the active one.

| Request | Effect |
| --- | --- |
| `GET /annotate/events` | Server-sent events. Follows the active tab unless `page` is given. |
| `POST /annotate/inspect` | Describe the element at `x`, `y`. |
| `POST /annotate/pins` | Stage a pin: `{ "pin": { "clientX", "clientY", "note" } }`. |
| `PATCH /annotate/pins/{id}` | Change a staged pin: `{ "patch": { "note" } }`. |
| `DELETE /annotate/pins/{id}` | Delete a staged pin. |
| `POST /annotate/pins/{id}/edits` | Try changes on the pinned element: `{ "edits": [{ "property", "value" }] }`. `property` is a CSS property or `text`. |
| `POST /annotate/submit` | Send the staged pins. Pins without a note stay while others have one. |
| `POST /annotate/clear` | Delete all staged pins. |
| `POST /annotate/batches/{batch}/pins/{pin}/reply` | Write on a sent pin: `{ "text", "author" }`. |
| `POST /annotate/freeze` | Freeze or unfreeze the page: `{ "frozen" }`. |

A pin can also carry `relatedPoints`, up to 11 `[x, y]` points of further elements, and `strokes`, up to 40 lists of points.

A `snapshot` event holds the whole state and replaces what the viewer had. It arrives on connecting, on a tab switch, and whenever pins move, are deleted, or a batch changes state. `staged` holds the unsent pins, `sent` the batches with the conversation on each pin, and `frozen` whether the page is frozen. `visible` is false for a pin that is scrolled out or no longer on the page. Sent pins inside iframes are always reported as not visible.

`--annotate-mode hybrid` uses a viewer when one is attached and the dock otherwise.

## From a script

```ts
const batch = await page.annotate({ prompt: 'What should change here?' });
for (const pin of batch.pins) {
  console.log(pin.note, pin.target.exactSelector, pin.source?.component);
}

await page.enableAnnotations();
const queued = await page.annotations();
const report = await page.verifyAnnotations(queued[0]);

await page.answerAnnotation(queued[0].id, 1, 'The label is shorter now', { status: 'resolved' });
const replies = await page.annotationReplies();
```

## From Rust

The `ferridriver-annotate` crate adds the methods to `Page`:

```rust
use ferridriver_annotate::{AnnotateOptions, PageAnnotations as _};

let batch = page.annotate(AnnotateOptions::default()).await?;
```

A page they are never called on is left alone: no script is injected and nothing runs.
