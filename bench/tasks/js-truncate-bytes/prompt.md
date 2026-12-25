Push messages have a limit in UTF-8 bytes. `truncate.mjs` cuts long titles, but our Korean users get messages rejected as too
long, and emoji sometimes turn into boxes or into a different emoji. Fix `truncate(text, maxBytes)`:

- If `text` fits in `maxBytes` UTF-8 bytes, return it unchanged.
- Otherwise return the longest start of `text` that fits together with a final `…`, without cutting through what a reader
  sees as one character: an accent stays on its letter, and a family emoji or a flag stays whole or goes completely.
- Remove spaces at the end of the kept part, before the `…`.
- If not even one such character fits with the `…`, return `…` alone, or `""` if that does not fit either.

It has to work for texts of several megabytes in well under a second. No dependencies.
