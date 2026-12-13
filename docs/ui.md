# UI rewrites

Two rewrites of the SDK's UI factory calls, each switched on by the request and off by default. Both
need the SDK's [`vocab`](contract.md#vocab), and both key on free references to the injected
globals, so the SDK's own code is untouched.

## `reactive_ui`

```ts
UIText("Total: ", `${t.value} ₽`)     // UIText("Total: ", () => `${t.value} ₽`): a reactive run
UIColumn(`${n.value} items`)          // UIColumn(UIText(() => `${n.value} items`))
```

The SDK's signals, desugared (`reactive_ui.rs`):

- a text or style expression that reads a signal is wrapped in an arrow: every part of a `UIText`
  call;
- a container's template child that reads a signal becomes a reactive text;
- a `.map` inside children bindings is memoized (`__uiMap`).

## `flatten_ui`

Two rewrites over UI factory calls (`flatten_ui.rs`). The SDK must have variadic factory dispatch
and the `__UI*` raw builders.

**Literal array arguments are spliced into variadic arguments**: `UIColumn([a, b])` →
`UIColumn(a, b)`. The SDK's runtime flattens array arguments one level anyway, so this drops an
array allocation per call site. Left alone: spreads, holes, nested array literals, function elements
(a lone function argument is reactive children), and an empty array beside other arguments (dropped,
it could leave a lone function).

**Calls whose arguments are all provably plain children go to the raw builders**:
`UIColumn(a, b)` → `__UIColumn([a, b])`. That skips the runtime's style probe and its scan of each
argument, and lets the unused dispatch be tree-shaken. Plain children are:

- known factory calls, `.style()` / `.onClick()` builder chains included;
- `const`s initialized from them (a fixpoint);
- falsy literals;
- string and template literals (`UIButton("Pay")` → `__UIButton(["Pay"])`: the raw builder's
  children path makes the string an anonymous text, as the dispatch does);
- `&&` / `?:` over those.

The reactive form lowers too: a lone literal closure, `UIColumn(() => […])`, becomes
`__UIColumn(() => […])` (the element's constructor branches on `typeof`), and it composes with
`reactive_ui`'s `__uiMap` on the same call. Anything not proved stays the normal call.
