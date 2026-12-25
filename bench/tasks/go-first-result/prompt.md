`first.go` asks several mirrors at once and takes the fastest. The number of goroutines in our service grows without end, slow
mirrors keep working for nobody, and when every mirror fails the call hangs. Fix `First`:

- Runs all sources at the same time and returns the first success.
- By the time `First` returns, the context of every source that is still running has been cancelled, and no goroutine started by
  `First` may stay blocked once its source returns. Do not wait for sources that are slow to stop.
- If all fail, returns an error that `errors.Is` matches with every one of their errors.
- If `ctx` ends first, returns its error (`ctx.Err()`) at once, even when sources ignore their context.
- With no sources, returns `ErrNoSources`.
- A source that panics counts as failed; the program must not crash.
