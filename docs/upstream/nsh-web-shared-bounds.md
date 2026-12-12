# NSH 0.9.0 web: a `sharedBounds` crossfade throws and stops the page

Draft of a bug report for Native Shell (checked with NSH 0.9.0,
`nsh-platform-web` 0.9.0, headless Chrome in CI). DexDrop keyed the
browser page's picture with `sharedBounds` from step to step; the page
stopped responding the first time a pair moved, so it uses no shared
transitions on the web (`docs/ARCHITECTURE.md`, ADR-010, "Shared
transitions").

## What happens

A view keyed with `sharedBounds` comes in the update its pair leaves, and
the two frames differ (DexDrop: a 340 pt radar giving way to a 200 pt
progress ring). The page logs, in this order (CI run 48999986137, "Web
page in a browser"):

```
Cannot read properties of null (reading 'property')
[nsh] nsh panicked: panicked at nsh-platform-web-0.9.0/src/lib.rs:1557:30:
RefCell already borrowed
unreachable
```

The old view stays on screen beside the new one, and nothing updates
after: the JS exception unwinds out of a call that holds `APP` borrowed
(`send` / `pump`), and every later call panics on that borrow.

## Cause

`web/nsh.js`, `endLayoutAnimation`: views queued in `disappearing` are
handed to `disappear(el, t.delete)` without checking the phase, where the
appearing ones are (`if (t?.create)`):

```js
for (const el of disappearing) {
  ...
  this.disappear(el, t.delete);   // t or t.delete may be null
}
```

The core's shared move (`core/shared.rs`, `pair_shared_elements`) ends its
items with `MountItem::LayoutAnimation(LayoutAnimation::default())`, so
the layout animation current when the batch ends has no `delete`, while
the crossfade (`crossfade`) queued the old view to fade. `disappear`
then reads `t.property` on `null`.

## Suggested fix

Take each disappearing view's phase when it is queued, or skip (remove at
once) when the current one has none:

```js
for (const el of disappearing) {
  ...
  if (t?.delete) this.disappear(el, t.delete);
  else { el.remove(); this.dropLeftWith(el); }
}
```

and catch exceptions at the wasm boundary, so one failed mount item does
not leave `APP` borrowed for good.
