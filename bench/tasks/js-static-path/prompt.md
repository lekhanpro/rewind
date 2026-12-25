`static-path.mjs` maps a request URL to a file for our static server. A security review found that it can be tricked into
reading files outside the public folder. File names with spaces or accents also give 404. Fix `resolveStatic(root, url)`:

- `url` is the raw request target, such as `/docs/a%20b.html?v=2`. The query is ignored and the path is percent-decoded
  exactly once.
- Returns the absolute path of the file. A path that names a folder by ending in `/` gets `index.html`.
- Returns `null`, never throws, for a bad percent code, a NUL byte, a backslash, or anything that would lead outside
  `root`, before or after decoding. Paths with `..` that stay inside `root` are fine.
- Names that merely start with dots, such as `/..notes.txt` or `/.well-known/x`, are ordinary files.
- A symlink that leads outside `root` also gives `null`. A symlink that stays inside is fine; return the path as asked,
  not the target. A file that does not exist still gets its path, because the server turns that into a 404.
- `root` may be relative, end with a slash, be `/`, or be a symlink itself.
