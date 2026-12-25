`src/lib.rs` reads durations from config files. A user wrote `100000h` and the job ran after a few minutes; another wrote `90`
and it ran at once. Make `parse` strict and exact:

- Units are `d`, `h`, `m`, `s` and `ms`. Each may appear once, from large to small: `1d12h`, `1h30m`, `250ms`. Spaces are allowed
  around the text and between parts (`1h 30m`), not between a number and its unit.
- A number is ASCII digits, with an optional fraction such as `1.5h`, which needs digits on both sides of the dot. A fraction is only
  allowed in the last part, and the result must be a whole number of nanoseconds, computed exactly. `0.1s` is exactly 100 ms.
- `0` alone needs no unit. Any other number without a unit is an error.
- Anything that does not fit a `std::time::Duration` is `Error::TooLarge`. Everything else that is wrong, also a value finer
  than a nanosecond, is `Error::Invalid`. When a text is both, either is fine. `parse` never panics.

`format` writes a duration so that `parse` reads back exactly the same one:

- Whole numbers of `d`, `h`, `m`, `s` and `ms`, in that order, each below the next larger unit, leaving out the zero ones: 90 minutes
  is `1h30m`, one and a half seconds is `1s500ms`. Zero is `0`.
- What is finer than a millisecond becomes a fraction of the `ms` part, without trailing zeros: `1m0.0005ms`, `1s2.25ms`.
