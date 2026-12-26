# Writing a workflow

A workflow is a JavaScript file that says which agents work on what, in which order. You write it, it runs without you, and you get back only what it returns. First find out for yourself what there is to do (list the files, read the diff), then write the script for exactly that.

```js
export const meta = {
  name: 'audit-routes',
  description: 'Check every route for missing authentication',
  phases: [{ title: 'Audit' }, { title: 'Verify' }],
}
const FOUND = { type: 'object', required: ['problems'], properties: { problems: { type: 'array', items: {
  type: 'object', required: ['line', 'why'], properties: { line: { type: 'integer' }, why: { type: 'string' } } } } } }
const VERDICT = { type: 'object', required: ['real', 'why'], properties: { real: { type: 'boolean' }, why: { type: 'string' } } }

const results = await pipeline(args.files,
  file => agent(`Read ${file}. Which handlers can be reached without logging in? Report line and reason.`,
    { label: file, phase: 'Audit', schema: FOUND, agentType: 'explorer' }),
  (found, file) => parallel((found?.problems ?? []).map(p => () =>
    agent(`Somebody claims about ${file}:${p.line}: ${p.why}\nTry to prove it wrong. Say real: true only if you cannot.`,
      { label: `${file}:${p.line}`, phase: 'Verify', schema: VERDICT, agentType: 'explorer' })
      .then(v => v?.real ? { file, ...p } : null))))
return results.flat().filter(Boolean)
```

## What a script has

- `agent(prompt, opts)` starts one agent. It answers with its last reply as text, or with the checked object when there is a `schema` (JSON Schema). It is `null` when the agent failed or the user stopped it, so filter with `.filter(Boolean)`. It throws when the answer does not fit the schema twice, or the budget is used up.
  `opts`: `label` (short, for the user), `phase`, `schema`, `agentType` (`'explorer'` only reads, `'worker'` can change files and is what you get without it, or a name of the user's own agents), `model` and `effort` (leave both out unless the user asked), `keep: false` (what it does to files is thrown away, for agents that only look or try something out), `branch`.
- `pipeline(items, stage1, stage2, …)` takes each item through all stages on its own. Each stage gets `(result, item, index)`. **Use this by default.**
- `parallel([() => agent(…), …])` runs functions at the same time and waits for all of them. Use it only when the next step needs all results together, such as removing duplicates. In both, what throws becomes `null`.
- `phase(title)` groups the agents after it. Inside `pipeline` and `parallel` use the option `phase` instead. `log(text)` tells the user something.
- `args` is the input. `budget.total`, `budget.spent()` and `budget.remaining()` count output tokens; `total` is `null` and `remaining()` is `Infinity` without a limit.
- `workflow(name, args)` runs another workflow, one level deep.

It is plain JavaScript with `await` and `return` at the top, no types and no imports. `meta` holds only plain values. There are no files, no network, no clock and no `Math.random()`: agents do all of that.

## Files

Every agent works in its own copy. It starts with everything that agents before it have finished, and what it changes is there for agents that start later. Two that work at the same time do not see each other. If both change the same file, or one makes a folder where the other makes a file, the first one's version is kept and you are told, so give agents that work at the same time different files.
To try the same thing in several ways, give each try its own `branch: 'a'`. Its work stays apart, also for later agents with the same branch, until `await join('a')` takes it over. Branches you do not join change nothing.

## What makes it good

- An agent knows only its prompt: say the goal, the exact paths, what is known already, and what to report.
- Let another agent check what matters, told to prove it wrong. Check edits by running the tests.
- Ask for data with a `schema` whenever the script goes on with the answer. Keep schemas small.
- Limit every loop, for example to 3 rounds, or until a round finds nothing new.
- If you leave something out, for example only take the first 20 files, say so with `log`.
- The user agrees to a plan that is made by running the script with made-up answers. When it then wants far more agents, or a model or `agentType` that was not in the plan, they are asked again.
- As many agents as the task has parts, not more. Each one costs as much as a small conversation.

## Going on

A workflow that was stopped or failed goes on with `resume` and its id. Agents that are done are not asked again, up to the first one whose prompt or files are different. To repair a script, add `edits` to `resume`.
