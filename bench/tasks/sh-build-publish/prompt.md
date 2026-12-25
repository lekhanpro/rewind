`publish.sh BUILD OUT` runs the build command `BUILD` (a string for `bash -c`), shows its output while keeping it in `build.log`, and
publishes what the build wrote as `OUT`. Yesterday a failed build was published as if it were fine, and users downloaded a half-written
file. Fix it:

- `BUILD` runs in the current folder with the variable `TARGET` set to a new temporary file, which it must fill. Its standard output and error go
  to our standard output and to `build.log`, which starts empty each time.
- If the build fails, exit with its exit code and leave `OUT` as it was. If it succeeds but `TARGET` is missing or empty, exit with 3, and
  leave `OUT` as it was.
- `OUT` must change from the old to the complete new content in one step, also when it lies on another disk than `/tmp`. If publishing
  fails, exit with 1. `OUT` gets mode 644.
- No temporary files stay behind anywhere, whether it works, fails, or is stopped with TERM or INT.
- `OUT` may have spaces, and its folder already exists.
