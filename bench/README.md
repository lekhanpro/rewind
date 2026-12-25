# Benchmarks

Two questions, measured apart:

- [`undo/`](undo/README.md): after an agent changed files, does going back really restore them?
- `tasks/` and `run.py`: does an agent solve small coding tasks, how long does it take, and what does it cost?

**There are no agent scores here yet.** No run with a real model has been made. What has been run are the undo benchmark,
driven by a scripted model, and the checks of the harness itself.

You need Linux, Python 3.11 or later, Git, Bash and, for the undo benchmark and Rewind, bubblewrap and Cargo. No Python
packages. All commands below start in the root of the repository.

```sh
export CARGO_TARGET_DIR=$PWD/target/bench
cargo build --release --bin rewind
```

## Check the harness first (free, offline)

```sh
python3 bench/tasks/validate.py                                             # are the tasks fair?
python3 bench/run.py selftest --rewind target/bench/release/rewind          # does the runner grade correctly?
python3 bench/undo/undo.py selftest                                         # does the undo benchmark notice failures?
```

`run.py selftest` uses agents whose results are known: one copies the reference solution, one the wrong fix, one hangs, and
in a race only one lane does the work. With `--rewind` it also runs the real program over every task with a scripted model
that writes the solution. That proves the plumbing, and says nothing about how well Rewind solves tasks.

## The tasks

20 tasks: 6 Python, 4 JavaScript, 4 Go, 3 Rust, 3 shell. None downloads anything. Tasks whose language is not installed are
skipped and named in the report. In `tasks/<name>/`:

| | |
|---|---|
| `prompt.md` | what the agent is told |
| `start/` | the files it starts with |
| `task.json` | the tools needed, the hidden check, and an example command that the agent does get to see |
| `check/` | files of the hidden check, copied in only after the agent has finished |
| `solution/` | a reference solution, to prove that the task can be done |
| `wrong/` | a tempting fix that must fail |

`validate.py` proves for each task that the check fails on the start and on the wrong fix, passes on the solution, and takes
less than 10 seconds each time. `--repeat 5` looks for flaky checks, `--show` prints why the wrong ones fail.
Of the 20 wrong fixes, 15 pass the example that the agent sees. Those are the cases where "the test is green" is not enough.

## Run an agent (costs money)

```sh
python3 bench/run.py --rewind target/bench/release/rewind --model anthropic/<model> --out bench-results/single.json
python3 bench/run.py --rewind target/bench/release/rewind --model anthropic/<model> --race 3 --out bench-results/race.json
python3 bench/run.py --agent 'some-agent --yes "$(cat "$BENCH_PROMPT_FILE")"' --out bench-results/other.json
```

Any command works as `--agent`. It runs with Bash in a fresh copy of the project, which is a Git repository, and changes the
files there. Try one task first with `--tasks 'py-csv*'`. Use `--repeat 3` or more before comparing anything.

You get a JSON file, a table as `.md` next to it, and the full output of each run in a `-logs` folder. Logs can contain
whatever the agent printed, so read them before you share them.

- **Passed** means that the hidden check passes. The exit code of the agent is recorded but does not count.
- **Race**: Rewind holds its own race, with the example as the check. For other agents `run.py` starts N copies and takes
  the first to finish that passes the example. The hidden check never picks the winner. Time is that of the slowest lane,
  and tokens and cost are those of all lanes together.
- **Tokens** come from what the agent prints: Rewind's events, or a JSON object with `usage` or `total_cost_usd`. Input
  includes cached input. If any run in a row did not report them, the row says "not reported".
- **Cost** is what the agent reports, or is worked out from `--price IN,OUT,CACHED` in dollars per million tokens. Rewind
  reports tokens but no cost, so give it `--price`. Writing to the cache is charged like normal input here, which some
  providers price differently.

## Limits

- Twenty small tasks, each in one or two files, written by the makers of Rewind. They say little about work in a large
  code base, and a difference of one or two tasks between agents is noise.
- The solutions are in this repository. An agent that can read outside its folder, or a model that was trained on it, could
  look them up. The path of the project does not name the task, but the `BENCH_` variables show that it is a benchmark.
- `--agent` commands are not put in a sandbox. They run as you, with your keys.
- Times depend on the machine, the provider and `--jobs`. Use `--jobs 1` to compare times.
- Rewind hides your home folder from the agent. If a language is installed there, name its folder under `expose` in Rewind's
  settings, or the agent cannot run it. The self-test does this by itself.
