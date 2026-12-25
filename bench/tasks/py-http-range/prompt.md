`ranges.py` answers HTTP `Range` headers for our download server. Resumed downloads come out one byte short, and some
players that ask for the last part of a file get an error. Fix `parse_range`.

It must follow RFC 9110 for a single range:

- `bytes=0-99` is the first 100 bytes. Both ends are included. An end past the file means the end of the file.
- `bytes=500-` is everything from byte 500. `bytes=-500` is the last 500 bytes, or the whole file if it is shorter.
- Return `(start, stop)` ready for `data[start:stop]`.
- Return `None` when the header should be ignored and the whole file sent: another unit, several ranges, or broken syntax,
  including an end before the start.
- Raise `Unsatisfiable` when the syntax is fine but no byte of the file is covered.

`content_range` must keep matching what is sent. Keep the function names and signatures.
