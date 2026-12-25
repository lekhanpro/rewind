`summary.go` counts log levels. For some logs the totals are far too low, and no error is reported. Fix `Summarize`:

- Each line is one JSON object with a `level`. Count lines per level, in lower case; a missing or empty level counts as
  `unknown`. Lines may be of any length: some hold whole stack traces or uploaded images.
- Lines end with `\n` or `\r\n`. The last one may have no line end. Lines with only spaces are skipped.
- A line that is not a JSON object counts in `Broken`, and work goes on. `null`, a number and a list are not objects. Neither
  is a line with something after the object. A `level` that is not a string also counts as broken.
- Any read error other than the normal end is returned, together with the summary so far. The unfinished line before such an
  error is not counted.
- `Longest` is the length in bytes of the longest line, without its line end, skipped and broken lines included.
